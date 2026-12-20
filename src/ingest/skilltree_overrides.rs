use std::collections::{BTreeSet, HashMap};

use anyhow::{Result, bail};
use serde_json::{Map as JsonMap, Value as JsonValue, json};

use crate::db::CoverageStatusCounts;

use super::skilltree::{BasePassiveIndex, granted_skill_cov};
use super::skilltree_schema::{
    LuaTreeAscendancy, LuaTreeClass, LuaTreeDump, SkilltreeAscendancy, SkilltreeExport,
    build_passive_tags, compute_passive_mat_cols, extract_clean_stats,
};
use super::tables::{EntityMatCols, TableInserter};
use super::types::PassiveCounts;
use super::util::clean_skilltree_stat_text;

struct OverrideCtx<'a, 'b> {
    skilltree: &'a SkilltreeExport,
    lua_tree: &'a LuaTreeDump,
    index: &'a BasePassiveIndex<'b>,
}

fn insert_passive_override(
    inserter: &mut TableInserter<'_, '_>,
    ctx: &OverrideCtx<'_, '_>,
    class_name: &str,
    asc: Option<(&str, &str)>,
    target: (&str, u32),
    override_skill_id: u32,
    base_obj: &JsonMap<String, JsonValue>,
) -> Result<Option<CoverageStatusCounts>> {
    let (target_str, target_id) = target;
    let (scope_kind, scope) = match asc {
        Some((aid, _)) => ("ascendancy", aid),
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

    let (mut merged_obj, ov_name, clean_stats) =
        merge_passive_override(base_obj, ov_obj, class_name, asc, override_skill_id);

    let mut ov_summary = None;
    let mut granted_cov = CoverageStatusCounts::default();
    if let Some(ov_cov) = ctx
        .lua_tree
        .passive_coverage
        .get(target_str)
        .and_then(|nc| nc.overrides.get(scope))
    {
        let summary = inserter.record_coverage(
            "passive",
            target_str,
            scope,
            ov_cov
                .lines
                .iter()
                .map(|l| (l.line.as_str(), l.status.as_str())),
        )?;
        merged_obj.insert(
            "coverage_summary".to_string(),
            json!({
                "unknown": ov_cov.unknown,
                "extra": ov_cov.extra,
                "full": summary.full,
                "partial": summary.partial,
                "none": summary.none,
            }),
        );
        ov_summary = Some(summary);
        granted_cov = granted_skill_cov(&ctx.index.gem_cov_by_effect, ov_cov)?;
    }

    let (rank_tier, flags) = compute_passive_mat_cols(&merged_obj, &clean_stats);
    let ggg_id = merged_obj
        .get("id")
        .and_then(JsonValue::as_str)
        .unwrap_or("");
    let asc_id_col = merged_obj
        .get("ascendancyId")
        .and_then(JsonValue::as_str)
        .unwrap_or("");
    let payload = serde_json::to_string(&merged_obj)?;
    let tags_asc = asc
        .map(|(aid, _)| aid)
        .or_else(|| merged_obj.get("ascendancyId").and_then(JsonValue::as_str));
    let tags_str = build_passive_tags(
        &merged_obj,
        tags_asc,
        &ctx.index.asc_id_to_meta,
        Some(scope),
    );
    let body_str = clean_stats.join("\n");
    let zero_cov = CoverageStatusCounts::default();
    inserter.record_entity_and_fts(
        ("passive", target_str, scope),
        (&ov_name, &ov_name),
        EntityMatCols {
            rank_tier,
            flags,
            pob_id: ggg_id,
            full_name: "",
            ascendancy_id: asc_id_col,
        },
        &payload,
        ov_summary.as_ref().unwrap_or(&zero_cov),
        (&tags_str, &body_str),
    )?;
    Ok(ov_summary.map(|mut summary| {
        summary += &granted_cov;
        summary
    }))
}

fn add_unoverridden_cov(
    nodes: &BTreeSet<u32>,
    overridden: &BTreeSet<u32>,
    node_cov_by_id: &HashMap<u32, CoverageStatusCounts>,
    total: &mut CoverageStatusCounts,
) {
    for &nid in nodes {
        if !overridden.contains(&nid)
            && let Some(nc) = node_cov_by_id.get(&nid)
        {
            total.full += nc.full;
            total.partial += nc.partial;
            total.none += nc.none;
        }
    }
}

pub(super) fn insert_overrides_and_ascendancies(
    skilltree: &SkilltreeExport,
    lua_tree: &LuaTreeDump,
    index: &BasePassiveIndex<'_>,
    counts: &mut PassiveCounts,
    inserter: &mut TableInserter<'_, '_>,
) -> Result<(usize, usize)> {
    let mut pob_class_by_name: HashMap<&str, &LuaTreeClass> = HashMap::new();
    let mut pob_asc_by_internal: HashMap<&str, (&LuaTreeClass, &LuaTreeAscendancy)> =
        HashMap::new();
    for cls in &lua_tree.classes {
        pob_class_by_name.insert(cls.name.as_str(), cls);
        for asc in &cls.ascendancies {
            pob_asc_by_internal.insert(asc.internal_id.as_str(), (cls, asc));
        }
    }

    let ctx = OverrideCtx {
        skilltree,
        lua_tree,
        index,
    };
    let mut playable_classes = 0usize;
    let mut ascendancy_count = 0usize;

    for cls in &skilltree.classes {
        let named_ascs: Vec<&SkilltreeAscendancy> = cls
            .ascendancies
            .iter()
            .filter(|a| a.name.as_deref().is_some_and(|n| !n.is_empty()))
            .collect();
        if named_ascs.is_empty() {
            continue;
        }
        playable_classes += 1;

        for (target_str, &override_skill_id) in &cls.override_pairs {
            let Ok(target_id) = target_str.parse::<u32>() else {
                counts.skipped_missing_override_targets += 1;
                continue;
            };
            let Some(base_obj) = index.real_nodes.get(&target_id) else {
                counts.skipped_missing_override_targets += 1;
                continue;
            };
            insert_passive_override(
                inserter,
                &ctx,
                &cls.name,
                None,
                (target_str, target_id),
                override_skill_id,
                base_obj,
            )?;
            counts.class_overrides += 1;
        }

        let pob_cls = pob_class_by_name.get(cls.name.as_str()).copied();
        for asc in named_ascs {
            let asc_name = asc.name.as_deref().expect("filtered non-empty name");
            ascendancy_count += 1;

            let mut asc_override_cov = CoverageStatusCounts::default();
            let mut overridden_target_ids: BTreeSet<u32> = BTreeSet::new();
            let mut inferred_parent_asc: Option<String> = None;
            for (target_str, &override_skill_id) in &asc.override_pairs {
                let Ok(target_id) = target_str.parse::<u32>() else {
                    counts.skipped_missing_override_targets += 1;
                    continue;
                };
                let Some(base_obj) = index.real_nodes.get(&target_id) else {
                    counts.skipped_missing_override_targets += 1;
                    continue;
                };
                overridden_target_ids.insert(target_id);
                if inferred_parent_asc.is_none()
                    && let Some(parent_aid) =
                        base_obj.get("ascendancyId").and_then(JsonValue::as_str)
                {
                    inferred_parent_asc = Some(parent_aid.to_string());
                }
                if let Some(summary) = insert_passive_override(
                    inserter,
                    &ctx,
                    &cls.name,
                    Some((&asc.id, asc_name)),
                    (target_str, target_id),
                    override_skill_id,
                    base_obj,
                )? {
                    asc_override_cov += &summary;
                }
                counts.ascendancy_overrides += 1;
            }

            let pob_asc = pob_asc_by_internal.get(asc.id.as_str()).map(|(_, a)| *a);
            let (base_asc_id, start_node_id, node_count, cov_summary) = if let Some(nodes) =
                index.asc_nodes_by_id.get(&asc.id)
                && !nodes.is_empty()
            {
                let start_id = pob_asc
                    .and_then(|a| a.start_node_id)
                    .or_else(|| index.asc_start_nodes.get(&asc.id).copied());
                let cov = if overridden_target_ids.is_empty() {
                    index
                        .asc_cov_counts
                        .get(&asc.id)
                        .cloned()
                        .unwrap_or_default()
                } else {
                    let mut total = asc_override_cov.clone();
                    add_unoverridden_cov(
                        nodes,
                        &overridden_target_ids,
                        &index.node_cov_by_id,
                        &mut total,
                    );
                    total
                };
                (asc.id.clone(), start_id, nodes.len(), cov)
            } else {
                let parent_id = inferred_parent_asc.unwrap_or_else(|| asc.id.clone());
                let mut effective_nodes = index
                    .asc_nodes_by_id
                    .get(&parent_id)
                    .cloned()
                    .unwrap_or_default();
                let mut total = asc_override_cov.clone();
                add_unoverridden_cov(
                    &effective_nodes,
                    &overridden_target_ids,
                    &index.node_cov_by_id,
                    &mut total,
                );
                effective_nodes.extend(overridden_target_ids.iter().copied());
                let start_id = pob_asc
                    .and_then(|a| a.start_node_id)
                    .or_else(|| index.asc_start_nodes.get(&asc.id).copied())
                    .or_else(|| index.asc_start_nodes.get(&parent_id).copied())
                    .or_else(|| {
                        pob_asc_by_internal
                            .get(parent_id.as_str())
                            .and_then(|(_, pa)| pa.start_node_id)
                    });
                (parent_id, start_id, effective_nodes.len(), total)
            };
            let asc_json = json!({
                "id": asc.id,
                "name": asc_name,
                "class": cls.name,
                "base_ascendancy_id": base_asc_id,
                "class_integer_id": pob_cls.map(|c| c.integer_id),
                "class_start_node_id": pob_cls.and_then(|c| c.start_node_id),
                "ascend_class_id": pob_asc.map(|a| a.ascend_class_id),
                "start_node_id": start_node_id,
                "node_count": node_count,
                "override_pairs": asc.override_pairs,
                "coverage_summary": cov_summary,
            });
            let payload = serde_json::to_string(&asc_json)?;
            let tags_str = format!("ascendancy {} {}", cls.name, asc.id);
            let body_str = format!("{asc_name} ascendancy for {}", cls.name);
            inserter.record_entity_and_fts(
                ("ascendancy", &asc.id, &cls.name),
                (asc_name, asc_name),
                EntityMatCols {
                    rank_tier: 0,
                    ascendancy_id: &asc.id,
                    ..Default::default()
                },
                &payload,
                &CoverageStatusCounts::default(),
                (&tags_str, &body_str),
            )?;
        }
    }

    Ok((playable_classes, ascendancy_count))
}

fn merge_passive_override(
    base_obj: &JsonMap<String, JsonValue>,
    ov_obj: &JsonMap<String, JsonValue>,
    class_name: &str,
    asc: Option<(&str, &str)>,
    override_skill_id: u32,
) -> (JsonMap<String, JsonValue>, String, Vec<String>) {
    let mut merged = base_obj.clone();
    if let Some(base_id) = base_obj.get("id").cloned() {
        merged.insert("base_id".to_string(), base_id);
    }
    if let Some(base_name) = base_obj.get("name").cloned() {
        merged.insert("base_name".to_string(), base_name);
    }
    if let Some(ov_id) = ov_obj.get("id").cloned() {
        merged.insert("override_id".to_string(), ov_id);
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
    let raw_name = merged.get("name").and_then(JsonValue::as_str).unwrap_or("");
    let name = clean_skilltree_stat_text(raw_name);
    if name != raw_name {
        merged.insert("name".to_string(), json!(&name));
    }

    (merged, name, clean_stats)
}
