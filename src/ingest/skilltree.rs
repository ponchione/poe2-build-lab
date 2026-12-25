use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, params};
use serde_json::{Map as JsonMap, Value as JsonValue, json};

use crate::db::CoverageStatusCounts;
use crate::db::query::{json_bool, value_as_u32};

use super::lua_dump::json_str;
use super::skilltree_overrides::insert_overrides_and_ascendancies;
use super::skilltree_schema::{
    LuaNodeCoverage, LuaTreeDump, SkilltreeExport, build_passive_tags, compute_passive_mat_cols,
    extract_clean_stats, tally_passive_flags,
};
use super::tables::TableInserter;
use super::util::clean_skilltree_stat_text;

pub(super) struct BasePassiveIndex<'a> {
    pub(super) real_nodes: BTreeMap<u32, JsonMap<String, JsonValue>>,
    pub(super) asc_id_to_meta: HashMap<&'a str, (&'a str, &'a str)>,
    pub(super) asc_nodes_by_id: HashMap<String, BTreeSet<u32>>,
    pub(super) asc_start_nodes: HashMap<String, u32>,
    /// Coverage of each node, including the skills it grants.
    pub(super) node_cov_by_id: HashMap<u32, CoverageStatusCounts>,
    pub(super) gem_cov_by_effect: HashMap<String, CoverageStatusCounts>,
}

/// Records a node's coverage lines and its `coverage_summary`. Returns the coverage of the node's
/// own lines, then the same with the skills it grants added.
pub(super) fn record_node_coverage(
    inserter: &mut TableInserter<'_, '_>,
    (id, scope): (&str, &str),
    node: &LuaNodeCoverage,
    payload: &mut JsonMap<String, JsonValue>,
    gem_cov_by_effect: &HashMap<String, CoverageStatusCounts>,
) -> Result<(CoverageStatusCounts, CoverageStatusCounts)> {
    let own = inserter.record_coverage("passive", id, scope, &node.lines)?;
    payload.insert(
        "coverage_summary".to_string(),
        json!({
            "unknown": node.unknown,
            "extra": node.extra,
            "full": own.full,
            "partial": own.partial,
            "none": own.none,
        }),
    );
    let mut total = own.clone();
    for skill_id in &node.granted_skill_ids {
        let Some(cov) = gem_cov_by_effect.get(skill_id) else {
            bail!("passive grants skill {skill_id}, which has no gem row in the index");
        };
        total += cov;
    }
    Ok((own, total))
}

fn load_gem_cov_by_effect(conn: &Connection) -> Result<HashMap<String, CoverageStatusCounts>> {
    let mut stmt = conn.prepare(
        "SELECT json_extract(json, '$.granted_effect_id'), cov_full, cov_partial, cov_none \
         FROM entities WHERE kind = 'gem' AND json_extract(json, '$.granted_effect_id') IS NOT NULL",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            CoverageStatusCounts {
                full: r.get(1)?,
                partial: r.get(2)?,
                none: r.get(3)?,
            },
        ))
    })?;
    rows.collect::<rusqlite::Result<_>>().map_err(Into::into)
}

pub(super) fn insert_skilltree(
    conn: &Connection,
    mut skilltree: SkilltreeExport,
    lua_tree: &LuaTreeDump,
    inserter: &mut TableInserter<'_, '_>,
) -> Result<()> {
    let real_nodes = collect_real_nodes(std::mem::take(&mut skilltree.nodes), inserter)?;
    insert_passive_edges(conn, &real_nodes, inserter)?;

    let mut asc_id_to_meta: HashMap<&str, (&str, &str)> = HashMap::new();
    for cls in &skilltree.classes {
        for asc in &cls.ascendancies {
            if let Some(asc_name) = asc.name.as_deref()
                && !asc_name.is_empty()
            {
                asc_id_to_meta.insert(&asc.id, (asc_name, &cls.name));
            }
        }
    }
    let mut index = BasePassiveIndex {
        real_nodes,
        asc_id_to_meta,
        asc_nodes_by_id: HashMap::new(),
        asc_start_nodes: HashMap::new(),
        node_cov_by_id: HashMap::new(),
        gem_cov_by_effect: load_gem_cov_by_effect(conn)?,
    };
    insert_base_passives(lua_tree, &mut index, inserter)?;
    insert_overrides_and_ascendancies(&skilltree, lua_tree, &index, inserter)
}

fn collect_real_nodes(
    raw_nodes: BTreeMap<String, JsonValue>,
    inserter: &mut TableInserter<'_, '_>,
) -> Result<BTreeMap<u32, JsonMap<String, JsonValue>>> {
    let counts = &mut inserter.tally.passives;
    let mut real_nodes: BTreeMap<u32, JsonMap<String, JsonValue>> = BTreeMap::new();
    for (key, val) in raw_nodes {
        if key == "root" {
            counts.dropped_root += 1;
            continue;
        }
        let JsonValue::Object(obj) = val else {
            continue;
        };
        if obj.get("id").is_none_or(JsonValue::is_null) {
            counts.dropped_null_id += 1;
            continue;
        }
        let skill_id: u32 = key
            .parse()
            .with_context(|| format!("non-numeric real passive key '{key}' in data.json"))?;
        real_nodes.insert(skill_id, obj);
    }
    counts.total_real = real_nodes.len();
    Ok(real_nodes)
}

fn insert_passive_edges(
    conn: &Connection,
    real_nodes: &BTreeMap<u32, JsonMap<String, JsonValue>>,
    inserter: &mut TableInserter<'_, '_>,
) -> Result<()> {
    let mut edges: BTreeSet<(u32, u32)> = BTreeSet::new();
    for (&u, obj) in real_nodes {
        if json_bool(obj, "isMastery") {
            continue;
        }
        for field in ["in", "out"] {
            let targets = obj.get(field).and_then(JsonValue::as_array);
            for v in targets.into_iter().flatten().filter_map(value_as_u32) {
                if v != u
                    && let Some(other) = real_nodes.get(&v)
                    && !json_bool(other, "isMastery")
                {
                    edges.insert((u.min(v), u.max(v)));
                }
            }
        }
    }

    let mut edge_stmt =
        conn.prepare("INSERT INTO passive_edges (from_id, to_id) VALUES (?1, ?2)")?;
    for (a, b) in &edges {
        edge_stmt.execute(params![*a, *b])?;
    }
    inserter.tally.passive_edges = edges.len();
    Ok(())
}

fn insert_base_passives(
    lua_tree: &LuaTreeDump,
    index: &mut BasePassiveIndex<'_>,
    inserter: &mut TableInserter<'_, '_>,
) -> Result<()> {
    for (&skill_id, base_obj) in &index.real_nodes {
        tally_passive_flags(base_obj, &mut inserter.tally.passives);

        let id_str = skill_id.to_string();
        let mut enriched = base_obj.clone();
        let name = clean_skilltree_stat_text(json_str(base_obj, "name"));
        if base_obj.contains_key("name") {
            enriched.insert("name".to_string(), json!(name));
        }
        let clean_stats = extract_clean_stats(base_obj);
        enriched.insert("clean_stats".to_string(), json!(clean_stats));

        let is_class_start = base_obj
            .get("classStartIndex")
            .and_then(JsonValue::as_array)
            .is_some_and(|a| !a.is_empty());
        let is_blank_placeholder = name.is_empty()
            && clean_stats.is_empty()
            && !is_class_start
            && !["isJewelSocket", "isMastery", "isAscendancyStart"]
                .into_iter()
                .any(|flag| json_bool(base_obj, flag));
        if is_blank_placeholder {
            enriched.insert("is_blank_placeholder".to_string(), json!(true));
        }

        if let Some(asc_id) = base_obj.get("ascendancyId").and_then(JsonValue::as_str) {
            index
                .asc_nodes_by_id
                .entry(asc_id.to_string())
                .or_default()
                .insert(skill_id);
            if json_bool(base_obj, "isAscendancyStart") {
                index
                    .asc_start_nodes
                    .entry(asc_id.to_string())
                    .or_insert(skill_id);
            }
            if let Some((asc_name, cls_name)) = index.asc_id_to_meta.get(asc_id) {
                enriched.insert("ascendancy_name".to_string(), json!(asc_name));
                enriched.insert("ascendancy_class".to_string(), json!(cls_name));
            }
        }

        let mut body_lines = clean_stats.clone();
        let mut cov_counts = CoverageStatusCounts::default();
        let node_cov = lua_tree.passive_coverage.get(&id_str);
        if let Some(node_cov) = node_cov {
            if node_cov.no_radius {
                enriched.insert("no_radius".to_string(), json!(true));
            }
            if node_cov.contain_jewel_socket {
                enriched.insert("contain_jewel_socket".to_string(), json!(true));
            }
            let (own_cov, total_cov) = record_node_coverage(
                inserter,
                (&id_str, ""),
                node_cov,
                &mut enriched,
                &index.gem_cov_by_effect,
            )?;
            cov_counts = own_cov;
            index.node_cov_by_id.insert(skill_id, total_cov);

            for (eff_id, variant) in &node_cov.variants {
                if !variant.name.is_empty() {
                    body_lines.push(variant.name.clone());
                }
                let scope = format!("variant:{eff_id}");
                inserter.record_coverage("passive", &id_str, &scope, &variant.lines)?;
                body_lines.extend(variant.lines.iter().map(|l| l.line.clone()));
            }
        }

        let variant_effects = enriched
            .get_mut("variantEffects")
            .and_then(JsonValue::as_array_mut);
        for eff_obj in variant_effects
            .into_iter()
            .flatten()
            .filter_map(JsonValue::as_object_mut)
        {
            if let Some(eff_id) = eff_obj.get("effect").and_then(JsonValue::as_u64)
                && let Some(variant) = node_cov.and_then(|n| n.variants.get(&eff_id.to_string()))
                && !variant.name.is_empty()
            {
                eff_obj.insert("variant_name".to_string(), json!(variant.name));
            }
            body_lines.extend(extract_clean_stats(eff_obj));
        }

        inserter.record_entity_and_fts(
            ("passive", &id_str, ""),
            (&name, &name),
            compute_passive_mat_cols(&enriched, &clean_stats),
            &enriched,
            &cov_counts,
            (
                &build_passive_tags(&enriched, &index.asc_id_to_meta, None),
                &body_lines.join("\n"),
            ),
        )?;
    }

    Ok(())
}
