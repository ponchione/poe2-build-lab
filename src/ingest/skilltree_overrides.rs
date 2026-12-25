use std::collections::BTreeSet;

use anyhow::{Result, bail};
use serde_json::{Map as JsonMap, Value as JsonValue, json};

use crate::db::CoverageStatusCounts;

use super::lua_dump::json_str;
use super::skilltree::{BasePassiveIndex, record_node_coverage};
use super::skilltree_schema::{
    LuaTreeDump, SkilltreeExport, build_passive_tags, compute_passive_mat_cols, extract_clean_stats,
};
use super::tables::{EntityMatCols, TableInserter};
use super::util::clean_skilltree_stat_text;

struct OverrideCtx<'a, 'b> {
    skilltree: &'a SkilltreeExport,
    lua_tree: &'a LuaTreeDump,
    index: &'a BasePassiveIndex<'b>,
}

/// Inserts one overridden passive row and returns its coverage, including the skills it grants.
/// Returns `None` when the overridden node does not exist.
fn insert_passive_override(
    inserter: &mut TableInserter<'_, '_>,
    ctx: &OverrideCtx<'_, '_>,
    class_name: &str,
    asc: Option<(&str, &str)>,
    target: &str,
    override_skill_id: u32,
) -> Result<Option<(u32, CoverageStatusCounts)>> {
    let Some((target_id, base_obj)) = target
        .parse()
        .ok()
        .and_then(|id| Some((id, ctx.index.real_nodes.get(&id)?)))
    else {
        inserter.tally.passives.skipped_missing_override_targets += 1;
        return Ok(None);
    };
    let (scope_kind, scope) = match asc {
        Some((asc_id, _)) => ("ascendancy", asc_id),
        None => ("class", class_name),
    };
    let Some(ov_obj) = ctx
        .skilltree
        .skill_overrides
        .get(&override_skill_id.to_string())
        .and_then(JsonValue::as_object)
    else {
        bail!(
            "missing skillOverrides entry {override_skill_id} referenced by {scope_kind} {scope} node {target_id}"
        );
    };

    let (mut merged, name, clean_stats) =
        merge_passive_override(base_obj, ov_obj, class_name, asc, override_skill_id);

    let (own_cov, total_cov) = match ctx
        .lua_tree
        .passive_coverage
        .get(target)
        .and_then(|nc| nc.overrides.get(scope))
    {
        Some(node_cov) => record_node_coverage(
            inserter,
            (target, scope),
            node_cov,
            &mut merged,
            &ctx.index.gem_cov_by_effect,
        )?,
        None => Default::default(),
    };
    inserter.record_entity_and_fts(
        ("passive", target, scope),
        (&name, &name),
        compute_passive_mat_cols(&merged, &clean_stats),
        &merged,
        &own_cov,
        (
            &build_passive_tags(&merged, &ctx.index.asc_id_to_meta, Some(scope)),
            &clean_stats.join("\n"),
        ),
    )?;
    Ok(Some((target_id, total_cov)))
}

pub(super) fn insert_overrides_and_ascendancies(
    skilltree: &SkilltreeExport,
    lua_tree: &LuaTreeDump,
    index: &BasePassiveIndex<'_>,
    inserter: &mut TableInserter<'_, '_>,
) -> Result<()> {
    let ctx = OverrideCtx {
        skilltree,
        lua_tree,
        index,
    };
    let pob_ascendancy = |id: &str| {
        let mut ascendancies = lua_tree.classes.iter().flat_map(|c| &c.ascendancies);
        ascendancies.find(|a| a.internal_id == id)
    };

    for cls in &skilltree.classes {
        let mut named_ascs = cls
            .ascendancies
            .iter()
            .filter_map(|asc| Some((asc, asc.name.as_deref().filter(|n| !n.is_empty())?)))
            .peekable();
        if named_ascs.peek().is_none() {
            continue;
        }
        inserter.tally.playable_classes += 1;

        for (target, &override_skill_id) in &cls.override_pairs {
            let inserted = insert_passive_override(
                inserter,
                &ctx,
                &cls.name,
                None,
                target,
                override_skill_id,
            )?;
            inserter.tally.passives.class_overrides += usize::from(inserted.is_some());
        }

        let pob_cls = lua_tree.classes.iter().find(|c| c.name == cls.name);
        for (asc, asc_name) in named_ascs {
            inserter.tally.ascendancies += 1;

            let mut coverage = CoverageStatusCounts::default();
            let mut overridden_ids: BTreeSet<u32> = BTreeSet::new();
            for (target, &override_skill_id) in &asc.override_pairs {
                if let Some((target_id, cov)) = insert_passive_override(
                    inserter,
                    &ctx,
                    &cls.name,
                    Some((&asc.id, asc_name)),
                    target,
                    override_skill_id,
                )? {
                    coverage += &cov;
                    overridden_ids.insert(target_id);
                    inserter.tally.passives.ascendancy_overrides += 1;
                }
            }

            let base_asc_id = if index.asc_nodes_by_id.contains_key(&asc.id) {
                &asc.id
            } else {
                overridden_ids
                    .iter()
                    .find_map(|id| index.real_nodes[id].get("ascendancyId")?.as_str())
                    .unwrap_or(&asc.id)
            };
            let mut nodes = index
                .asc_nodes_by_id
                .get(base_asc_id)
                .cloned()
                .unwrap_or_default();
            for node_cov in nodes
                .difference(&overridden_ids)
                .filter_map(|id| index.node_cov_by_id.get(id))
            {
                coverage += node_cov;
            }
            nodes.extend(&overridden_ids);

            let pob_asc = pob_ascendancy(&asc.id);
            let start_node_id = pob_asc
                .and_then(|a| a.start_node_id)
                .or_else(|| index.asc_start_nodes.get(&asc.id).copied())
                .or_else(|| index.asc_start_nodes.get(base_asc_id).copied())
                .or_else(|| pob_ascendancy(base_asc_id)?.start_node_id);
            let payload = json!({
                "id": asc.id,
                "name": asc_name,
                "class": cls.name,
                "base_ascendancy_id": base_asc_id,
                "class_integer_id": pob_cls.map(|c| c.integer_id),
                "class_start_node_id": pob_cls.and_then(|c| c.start_node_id),
                "ascend_class_id": pob_asc.map(|a| a.ascend_class_id),
                "start_node_id": start_node_id,
                "node_count": nodes.len(),
                "override_pairs": asc.override_pairs,
                "coverage_summary": coverage,
            });
            inserter.record_entity_and_fts(
                ("ascendancy", &asc.id, &cls.name),
                (asc_name, asc_name),
                EntityMatCols {
                    ascendancy_id: &asc.id,
                    ..Default::default()
                },
                &payload,
                &CoverageStatusCounts::default(),
                (
                    &format!("ascendancy {} {}", cls.name, asc.id),
                    &format!("{asc_name} ascendancy for {}", cls.name),
                ),
            )?;
        }
    }

    Ok(())
}

fn merge_passive_override(
    base_obj: &JsonMap<String, JsonValue>,
    ov_obj: &JsonMap<String, JsonValue>,
    class_name: &str,
    asc: Option<(&str, &str)>,
    override_skill_id: u32,
) -> (JsonMap<String, JsonValue>, String, Vec<String>) {
    let mut merged = base_obj.clone();
    for (key, original) in [
        ("base_id", base_obj.get("id")),
        ("base_name", base_obj.get("name")),
        ("override_id", ov_obj.get("id")),
    ] {
        if let Some(value) = original {
            merged.insert(key.to_string(), value.clone());
        }
    }
    let scope_kind = if asc.is_some() { "ascendancy" } else { "class" };
    merged.insert("override_skill".to_string(), json!(override_skill_id));
    merged.insert("scope_kind".to_string(), json!(scope_kind));
    merged.insert("scope_class".to_string(), json!(class_name));
    if let Some((aid, aname)) = asc {
        merged.insert("ascendancyId".to_string(), json!(aid));
        merged.insert("ascendancy_name".to_string(), json!(aname));
        merged.insert("ascendancy_class".to_string(), json!(class_name));
    }

    for (k, v) in ov_obj {
        if matches!(
            k.as_str(),
            "skill" | "in" | "out" | "group" | "orbit" | "orbitIndex" | "x" | "y"
        ) {
            continue;
        }
        merged.insert(k.clone(), v.clone());
    }

    let clean_stats = extract_clean_stats(&merged);
    merged.insert("clean_stats".to_string(), json!(clean_stats));
    let name = clean_skilltree_stat_text(json_str(&merged, "name"));
    if merged.contains_key("name") {
        merged.insert("name".to_string(), json!(name));
    }

    (merged, name, clean_stats)
}
