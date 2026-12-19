use std::collections::HashMap;

use anyhow::{Result, bail};
use serde_json::Value as JsonValue;

use crate::db::{CoverageStatusCounts, IndexDb};
use crate::ingest::clean_skilltree_stat_text;
use crate::tree::{AscendancyTreeInfo, ClassTreeInfo, PassiveGraph, PassiveNode};

pub(super) fn build_unlock_constraints_json(
    node: &PassiveNode,
    graph: &PassiveGraph,
) -> Vec<JsonValue> {
    let mut out: Vec<JsonValue> = node
        .unlock_constraint_nodes
        .iter()
        .map(|&nid| JsonValue::from(nid))
        .collect();
    if let Some(vr) = node.variant_requirement {
        let parent = graph.node(vr.parent_node_id);
        let parent_name = parent
            .map(|p| clean_skilltree_stat_text(&p.name))
            .filter(|s| !s.is_empty());
        let eff_name = parent
            .and_then(|p| p.variant_effect(vr.effect_id))
            .map(|e| clean_skilltree_stat_text(&e.name))
            .filter(|s| !s.is_empty());
        let label = match (eff_name, parent_name) {
            (Some(e), Some(p)) => format!("Requires variant '{e}' on {p}"),
            (Some(e), None) => format!("Requires variant '{e}' on node #{}", vr.parent_node_id),
            (None, Some(p)) => format!("Requires variant #{} on {p}", vr.effect_id),
            (None, None) => format!(
                "Requires variant #{} on node #{}",
                vr.effect_id, vr.parent_node_id
            ),
        };
        out.push(JsonValue::String(label));
    }
    if let Some(ref aid) = node.unlock_constraint_ascendancy {
        let label = graph
            .ascendancy(aid)
            .map(|a| format!("Requires ascendancy: {}", a.name))
            .unwrap_or_else(|| format!("Requires ascendancy: {aid}"));
        out.push(JsonValue::String(label));
    }
    out
}

pub(super) fn load_passive_coverage_map(db: &IndexDb) -> Result<HashMap<(u32, String), String>> {
    let mut stmt = db
        .connection()
        .prepare_cached("SELECT id, scope, status FROM coverage WHERE kind = 'passive'")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;

    let mut counts: HashMap<(u32, String), CoverageStatusCounts> = HashMap::new();
    for row in rows {
        let (id_str, scope, status) = row?;
        let Ok(nid) = id_str.parse::<u32>() else {
            continue;
        };
        let entry = counts.entry((nid, scope)).or_default();
        match status.as_str() {
            "full" => entry.full += 1,
            "partial" => entry.partial += 1,
            "none" => entry.none += 1,
            _ => {}
        }
    }

    Ok(counts
        .into_iter()
        .map(|(key, c)| {
            let overall = if c.total() == 0 || (c.partial == 0 && c.none == 0) {
                "full"
            } else if c.full == 0 && c.partial == 0 {
                "none"
            } else {
                "partial"
            };
            (key, overall.to_string())
        })
        .collect())
}

pub(super) fn resolve_class_and_asc<'a>(
    graph: &'a PassiveGraph,
    class_name: &str,
    ascendancy: Option<&str>,
) -> Result<(&'a ClassTreeInfo, Option<&'a AscendancyTreeInfo>)> {
    let cls = graph
        .class(class_name.trim())
        .ok_or_else(|| anyhow::anyhow!("unknown or unplayable class '{}'", class_name.trim()))?;
    let asc_info = match ascendancy.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw_asc) => {
            let info = graph
                .ascendancy(raw_asc)
                .or_else(|| graph.ascendancy_by_name(raw_asc))
                .ok_or_else(|| anyhow::anyhow!("unknown ascendancy '{raw_asc}'"))?;
            if info.class_name != cls.name {
                bail!(
                    "ascendancy '{}' ({}) belongs to class '{}', not '{}'",
                    info.id,
                    info.name,
                    info.class_name,
                    cls.name
                );
            }
            Some(info)
        }
        None => None,
    };
    Ok((cls, asc_info))
}

pub(super) fn load_passive_recipes_map(db: &IndexDb) -> Result<HashMap<u32, Vec<String>>> {
    let mut stmt = db.connection().prepare_cached(
        "SELECT id, json_extract(json, '$.recipe') FROM entities WHERE kind = 'passive' AND scope = '' AND (flags & 16) != 0 AND json_extract(json, '$.recipe') IS NOT NULL AND json_extract(json, '$.recipe') != '[]'",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut out = HashMap::new();
    for row in rows {
        let (id_str, recipe_json) = row?;
        let Ok(nid) = id_str.parse::<u32>() else {
            continue;
        };
        if let Ok(recipe) = serde_json::from_str::<Vec<String>>(&recipe_json)
            && !recipe.is_empty()
        {
            out.insert(nid, recipe);
        }
    }
    Ok(out)
}
