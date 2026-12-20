use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::Value as JsonValue;

use crate::db::{
    CoverageRow, ENTITY_FLAG_HAS_RECIPE, ENTITY_FLAG_LINEAGE, ENTITY_FLAG_NOTABLE, IndexDb,
    ReadonlyDbCache, summarize_coverage,
};

use super::anoint::AnointCandidate;
use super::supports::SupportCandidate;
use super::supports_meta::{
    collect_support_conditional_lines, extract_gem_families, extract_string_array,
};

static SUPPORTS_DB_CACHE: ReadonlyDbCache<Vec<SupportCandidate>> = ReadonlyDbCache::new();
static ANOINT_DB_CACHE: ReadonlyDbCache<Vec<AnointCandidate>> = ReadonlyDbCache::new();

pub(crate) fn load_all_supports_cached(db: &IndexDb) -> Result<Arc<Vec<SupportCandidate>>> {
    SUPPORTS_DB_CACHE.get_or_load(db, load_all_supports_uncached)
}

pub(crate) fn load_anointable_notables_cached(db: &IndexDb) -> Result<Arc<Vec<AnointCandidate>>> {
    ANOINT_DB_CACHE.get_or_load(db, load_anointable_notables_uncached)
}

fn collect_coverage_rows_into(
    stmt: &mut rusqlite::Statement<'_>,
    params: impl rusqlite::Params,
    out: &mut BTreeMap<String, Vec<CoverageRow>>,
) -> Result<()> {
    let rows = stmt.query_map(params, |r| {
        Ok(CoverageRow {
            kind: r.get(0)?,
            id: r.get(1)?,
            scope: r.get(2)?,
            line: r.get(3)?,
            status: r.get(4)?,
        })
    })?;
    for row in rows {
        let cov = row?;
        out.entry(cov.id.clone()).or_default().push(cov);
    }
    Ok(())
}

fn load_all_supports_uncached(db: &IndexDb) -> Result<Vec<SupportCandidate>> {
    let mut coverage_by_id = BTreeMap::new();
    {
        let mut stmt = db.connection().prepare(
            "SELECT kind, id, scope, line, status FROM coverage \
             WHERE kind = 'support' AND scope = '' ORDER BY rowid",
        )?;
        collect_coverage_rows_into(&mut stmt, [], &mut coverage_by_id)?;
    }

    let mut stmt = db.connection().prepare(
        "SELECT id, name, flags, json FROM entities WHERE kind = 'support' AND scope = '' ORDER BY id ASC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, String>(3)?,
        ))
    })?;

    let mut out = Vec::new();
    for row in rows {
        let (gem_id, name, flags, json_str) = row?;
        let val: JsonValue = serde_json::from_str(&json_str)
            .with_context(|| format!("invalid JSON payload for support '{gem_id}'"))?;
        let Some(obj) = val.as_object() else {
            continue;
        };
        let get_bool = |k: &str| obj.get(k).and_then(JsonValue::as_bool).unwrap_or(false);
        let get_str = |k: &str| obj.get(k).and_then(JsonValue::as_str);

        let cov_rows = coverage_by_id
            .get(&gem_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let (coverage_status, _) = summarize_coverage(cov_rows);
        let index_unsupported_lines = cov_rows
            .iter()
            .filter(|c| c.status != "full")
            .map(|c| c.line.clone())
            .collect();
        let conditional_lines =
            collect_support_conditional_lines(obj, get_str("description").unwrap_or(""));

        out.push(SupportCandidate {
            gem_id,
            pob_id: get_str("pob_id").unwrap_or("").to_string(),
            variant_id: get_str("variant_id")
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
            name,
            gem_families: extract_gem_families(obj.get("gem_family")),
            tier: obj.get("tier").and_then(JsonValue::as_f64),
            natural_max_level: obj
                .get("natural_max_level")
                .and_then(JsonValue::as_u64)
                .unwrap_or(1) as u32,
            require_skill_types: extract_string_array(obj.get("require_skill_types")),
            exclude_skill_types: extract_string_array(obj.get("exclude_skill_types")),
            add_skill_types: extract_string_array(obj.get("add_skill_types")),
            ignore_minion_types: get_bool("ignore_minion_types"),
            support_gems_only: get_bool("support_gems_only"),
            is_trigger: get_bool("is_trigger"),
            is_lineage: (flags & ENTITY_FLAG_LINEAGE) != 0 || get_bool("is_lineage"),
            is_legacy: get_bool("legacy"),
            is_hidden: get_bool("hidden"),
            conditional_padding: !conditional_lines.is_empty(),
            conditional_lines,
            coverage_status,
            index_unsupported_lines,
        });
    }

    Ok(out)
}

#[derive(Deserialize)]
struct LeanAnointNodeJson<'a> {
    #[serde(default, borrow)]
    id: Option<Cow<'a, str>>,
    #[serde(rename = "isNotable", default)]
    is_notable: Option<bool>,
    #[serde(rename = "isBlighted", default)]
    is_blighted: Option<bool>,
    #[serde(default, borrow)]
    recipe: Option<Vec<Option<Cow<'a, str>>>>,
    #[serde(default, borrow)]
    clean_stats: Option<Vec<Option<Cow<'a, str>>>>,
    #[serde(default, borrow)]
    stats: Option<Vec<Option<Cow<'a, str>>>>,
}

fn load_anointable_notables_uncached(db: &IndexDb) -> Result<Vec<AnointCandidate>> {
    let mut stmt = db.connection().prepare_cached(&format!(
        "SELECT id, name, json FROM entities \
         WHERE kind = 'passive' AND scope = '' AND (flags & {ENTITY_FLAG_HAS_RECIPE}) != 0 \
           AND (flags & {ENTITY_FLAG_NOTABLE}) != 0 \
         ORDER BY CAST(id AS INTEGER) ASC"
    ))?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;

    struct RawAnointRow {
        id_str: String,
        node_id: u32,
        ggg_id: String,
        name: String,
        is_blighted: bool,
        recipe: Vec<String>,
        stats: Vec<String>,
    }

    let mut raw_rows = Vec::with_capacity(1024);
    for row in rows {
        let (id_str, name, json_str) = row?;
        let Ok(node_id) = id_str.parse::<u32>() else {
            continue;
        };
        let parsed: LeanAnointNodeJson<'_> = serde_json::from_str(&json_str)
            .with_context(|| format!("invalid JSON payload for passive node {id_str}"))?;
        if !parsed.is_notable.unwrap_or(false) {
            continue;
        }
        let recipe: Vec<String> = parsed
            .recipe
            .into_iter()
            .flatten()
            .flatten()
            .filter(|s| !s.is_empty())
            .map(Cow::into_owned)
            .collect();
        if recipe.is_empty() {
            continue;
        }
        raw_rows.push(RawAnointRow {
            ggg_id: parsed
                .id
                .map(Cow::into_owned)
                .unwrap_or_else(|| id_str.clone()),
            id_str,
            node_id,
            name,
            is_blighted: parsed.is_blighted.unwrap_or(false),
            recipe,
            stats: parsed
                .clean_stats
                .or(parsed.stats)
                .into_iter()
                .flatten()
                .flatten()
                .map(Cow::into_owned)
                .collect(),
        });
    }

    let mut coverage_by_id = BTreeMap::new();
    for id_chunk in raw_rows.chunks(500) {
        let placeholders = vec!["?"; id_chunk.len()].join(",");
        let sql = format!(
            "SELECT kind, id, scope, line, status FROM coverage \
             WHERE kind = 'passive' AND scope = '' AND id IN ({placeholders}) ORDER BY rowid"
        );
        let mut cov_stmt = db.connection().prepare(&sql)?;
        let params: Vec<&dyn rusqlite::ToSql> = id_chunk
            .iter()
            .map(|r| &r.id_str as &dyn rusqlite::ToSql)
            .collect();
        collect_coverage_rows_into(&mut cov_stmt, params.as_slice(), &mut coverage_by_id)?;
    }

    let mut out = Vec::with_capacity(raw_rows.len());
    for raw in raw_rows {
        let cov_rows = coverage_by_id
            .get(&raw.id_str)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let (coverage_status, _) = summarize_coverage(cov_rows);
        let (mut unparsed_lines, mut partial_lines) = (Vec::new(), Vec::new());
        for c in cov_rows {
            match c.status.as_str() {
                "none" => unparsed_lines.push(c.line.clone()),
                "partial" => partial_lines.push(c.line.clone()),
                _ => {}
            }
        }
        out.push(AnointCandidate {
            node_id: raw.node_id,
            ggg_id: raw.ggg_id,
            name: raw.name,
            is_blighted: raw.is_blighted,
            recipe: raw.recipe,
            stats: raw.stats,
            coverage_status,
            unparsed_lines,
            partial_lines,
        });
    }

    out.sort_by_key(|c| c.node_id);
    Ok(out)
}
