use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::Value as JsonValue;

use crate::db::{
    CoverageRow, ENTITY_FLAG_HAS_RECIPE, ENTITY_FLAG_LINEAGE, ENTITY_FLAG_NOTABLE, IndexDb,
    summarize_coverage,
};

use super::anoint::AnointCandidate;
use super::supports::SupportCandidate;
use super::supports_meta::{
    collect_support_conditional_lines, extract_gem_families, extract_string_array,
};

#[derive(Debug, Clone, PartialEq, Eq)]
struct DbCacheKey {
    path: String,
    file_len: u64,
    mtime_nanos: u128,
}

type SupportCacheEntry = (DbCacheKey, Arc<Vec<SupportCandidate>>);
type AnointCacheEntry = (DbCacheKey, Arc<Vec<AnointCandidate>>);

static SUPPORTS_DB_CACHE: OnceLock<Mutex<Option<SupportCacheEntry>>> = OnceLock::new();
static ANOINT_DB_CACHE: OnceLock<Mutex<Option<AnointCacheEntry>>> = OnceLock::new();

fn readonly_db_cache_key(db: &IndexDb) -> Option<DbCacheKey> {
    let conn = db.connection();
    let query_only: i64 = conn
        .query_row("PRAGMA query_only", [], |r| r.get(0))
        .unwrap_or(0);
    if query_only == 0 {
        return None;
    }
    let path_str = conn.path()?;
    if path_str.is_empty() {
        return None;
    }
    let meta = std::fs::metadata(Path::new(path_str)).ok()?;
    let mtime_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some(DbCacheKey {
        path: path_str.to_string(),
        file_len: meta.len(),
        mtime_nanos,
    })
}

pub(crate) fn load_all_supports_cached(db: &IndexDb) -> Result<Arc<Vec<SupportCandidate>>> {
    let key = readonly_db_cache_key(db);
    if let Some(ref k) = key {
        let guard = SUPPORTS_DB_CACHE
            .get_or_init(|| Mutex::new(None))
            .lock()
            .expect("supports db cache mutex poisoned");
        if let Some((ck, cv)) = guard.as_ref()
            && ck == k
        {
            return Ok(Arc::clone(cv));
        }
    }
    let loaded = Arc::new(load_all_supports_uncached(db)?);
    if let Some(k) = key {
        let mut guard = SUPPORTS_DB_CACHE
            .get_or_init(|| Mutex::new(None))
            .lock()
            .expect("supports db cache mutex poisoned");
        *guard = Some((k, Arc::clone(&loaded)));
    }
    Ok(loaded)
}

pub(crate) fn load_anointable_notables_cached(db: &IndexDb) -> Result<Arc<Vec<AnointCandidate>>> {
    let key = readonly_db_cache_key(db);
    if let Some(ref k) = key {
        let guard = ANOINT_DB_CACHE
            .get_or_init(|| Mutex::new(None))
            .lock()
            .expect("anoint db cache mutex poisoned");
        if let Some((ck, cv)) = guard.as_ref()
            && ck == k
        {
            return Ok(Arc::clone(cv));
        }
    }
    let loaded = Arc::new(load_anointable_notables_uncached(db)?);
    if let Some(k) = key {
        let mut guard = ANOINT_DB_CACHE
            .get_or_init(|| Mutex::new(None))
            .lock()
            .expect("anoint db cache mutex poisoned");
        *guard = Some((k, Arc::clone(&loaded)));
    }
    Ok(loaded)
}

fn load_all_supports_uncached(db: &IndexDb) -> Result<Vec<SupportCandidate>> {
    let mut coverage_by_id: BTreeMap<String, Vec<CoverageRow>> = BTreeMap::new();
    {
        let mut stmt = db.connection().prepare(
            "SELECT kind, id, scope, line, status FROM coverage \
             WHERE kind = 'support' AND scope = '' ORDER BY rowid",
        )?;
        let rows = stmt.query_map([], |r| {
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
            coverage_by_id.entry(cov.id.clone()).or_default().push(cov);
        }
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

    let mut out: Vec<SupportCandidate> = Vec::new();
    for row in rows {
        let (gem_id, name, flags, json_str) = row?;
        let val: JsonValue = serde_json::from_str(&json_str)
            .with_context(|| format!("invalid JSON payload for support '{gem_id}'"))?;
        let Some(obj) = val.as_object() else {
            continue;
        };

        let pob_id = obj
            .get("pob_id")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .to_string();
        let variant_id = obj
            .get("variant_id")
            .and_then(JsonValue::as_str)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let gem_families = extract_gem_families(obj.get("gem_family"));
        let tier = obj.get("tier").and_then(JsonValue::as_f64);
        let natural_max_level = obj
            .get("natural_max_level")
            .and_then(JsonValue::as_u64)
            .unwrap_or(1) as u32;
        let require_skill_types = extract_string_array(obj.get("require_skill_types"));
        let exclude_skill_types = extract_string_array(obj.get("exclude_skill_types"));
        let add_skill_types = extract_string_array(obj.get("add_skill_types"));
        let ignore_minion_types = obj
            .get("ignore_minion_types")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false);
        let support_gems_only = obj
            .get("support_gems_only")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false);
        let is_trigger = obj
            .get("is_trigger")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false);
        let is_lineage = (flags & ENTITY_FLAG_LINEAGE) != 0
            || obj
                .get("is_lineage")
                .and_then(JsonValue::as_bool)
                .unwrap_or(false);
        let is_legacy = obj
            .get("legacy")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false);
        let is_hidden = obj
            .get("hidden")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false);
        let description = obj
            .get("description")
            .and_then(JsonValue::as_str)
            .unwrap_or("");

        let cov_rows = coverage_by_id
            .get(&gem_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let (coverage_status, _counts) = summarize_coverage(cov_rows);
        let index_unsupported_lines: Vec<String> = cov_rows
            .iter()
            .filter(|c| c.status != "full")
            .map(|c| c.line.clone())
            .collect();

        let conditional_lines = collect_support_conditional_lines(obj, description);
        let conditional_padding = !conditional_lines.is_empty();

        out.push(SupportCandidate {
            gem_id,
            pob_id,
            variant_id,
            name,
            gem_families,
            tier,
            natural_max_level,
            require_skill_types,
            exclude_skill_types,
            add_skill_types,
            ignore_minion_types,
            support_gems_only,
            is_trigger,
            is_lineage,
            is_legacy,
            is_hidden,
            conditional_padding,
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

    let mut raw_rows: Vec<RawAnointRow> = Vec::with_capacity(1024);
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
            .map(|arr| {
                arr.into_iter()
                    .flatten()
                    .filter(|s| !s.is_empty())
                    .map(Cow::into_owned)
                    .collect()
            })
            .unwrap_or_default();
        if recipe.is_empty() {
            continue;
        }
        let ggg_id = parsed
            .id
            .map(Cow::into_owned)
            .unwrap_or_else(|| id_str.clone());
        let is_blighted = parsed.is_blighted.unwrap_or(false);
        let stats: Vec<String> = parsed
            .clean_stats
            .or(parsed.stats)
            .map(|arr| arr.into_iter().flatten().map(Cow::into_owned).collect())
            .unwrap_or_default();
        raw_rows.push(RawAnointRow {
            id_str,
            node_id,
            ggg_id,
            name,
            is_blighted,
            recipe,
            stats,
        });
    }

    let mut coverage_by_id: BTreeMap<String, Vec<CoverageRow>> = BTreeMap::new();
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
        let cov_rows = cov_stmt.query_map(params.as_slice(), |r| {
            Ok(CoverageRow {
                kind: r.get(0)?,
                id: r.get(1)?,
                scope: r.get(2)?,
                line: r.get(3)?,
                status: r.get(4)?,
            })
        })?;
        for cov in cov_rows {
            let cov = cov?;
            coverage_by_id.entry(cov.id.clone()).or_default().push(cov);
        }
    }

    let mut out: Vec<AnointCandidate> = Vec::with_capacity(raw_rows.len());
    for raw in raw_rows {
        let cov_rows = coverage_by_id
            .get(&raw.id_str)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let (coverage_status, _counts) = summarize_coverage(cov_rows);
        let mut unparsed_lines = Vec::new();
        let mut partial_lines = Vec::new();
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
