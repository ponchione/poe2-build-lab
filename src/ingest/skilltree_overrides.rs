use std::collections::{BTreeSet, HashMap};

use anyhow::{Result, bail};
use rusqlite::{Connection, params};
use serde_json::{Map as JsonMap, Value as JsonValue, json};

use crate::db::CoverageStatusCounts;

use super::skilltree::{BasePassiveIndex, build_passive_tags, extract_clean_stats};
use super::skilltree_schema::{
    LuaTreeAscendancy, LuaTreeClass, LuaTreeDump, SkilltreeAscendancy, SkilltreeExport,
};
use super::types::{IngestTally, PassiveCounts};

pub(super) fn insert_overrides_and_ascendancies(
    conn: &Connection,
    skilltree: &SkilltreeExport,
    lua_tree: &LuaTreeDump,
    index: &BasePassiveIndex<'_>,
    counts: &mut PassiveCounts,
    tally: &mut IngestTally,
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

    let mut ent_stmt = conn.prepare(
        "INSERT INTO entities (kind, id, name, scope, json) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    let mut cov_stmt = conn.prepare(
        "INSERT INTO coverage (kind, id, scope, line, status) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    let mut fts_stmt = conn.prepare(
        "INSERT INTO search_fts (kind, id, scope, name, tags, body) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;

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
            let Some(ov_obj) = skilltree
                .skill_overrides
                .get(&override_skill_id.to_string())
                .and_then(JsonValue::as_object)
            else {
                bail!(
                    "missing skillOverrides entry {} referenced by class {} node {}",
                    override_skill_id,
                    cls.name,
                    target_id
                );
            };

            let (mut merged_obj, ov_name, clean_stats) = merge_passive_override(
                base_obj,
                ov_obj,
                "class",
                &cls.name,
                None,
                None,
                override_skill_id,
            );

            if let Some(ov_cov) = lua_tree
                .passive_coverage
                .get(target_str)
                .and_then(|nc| nc.overrides.get(&cls.name))
            {
                let mut summary = CoverageStatusCounts::default();
                for line in &ov_cov.lines {
                    cov_stmt.execute(params![
                        "passive",
                        target_str,
                        &cls.name,
                        &line.line,
                        &line.status
                    ])?;
                    tally.record_coverage("passive", &line.status);
                    match line.status.as_str() {
                        "full" => summary.full += 1,
                        "partial" => summary.partial += 1,
                        "none" => summary.none += 1,
                        _ => {}
                    }
                }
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
            }

            let payload = serde_json::to_string(&merged_obj)?;
            ent_stmt.execute(params![
                "passive", target_str, &ov_name, &cls.name, &payload
            ])?;
            tally.record_entity("passive");

            let tags_str = build_passive_tags(
                &merged_obj,
                merged_obj.get("ascendancyId").and_then(JsonValue::as_str),
                &index.asc_id_to_meta,
                Some(&cls.name),
            );
            let body_str = clean_stats.join("\n");
            fts_stmt.execute(params![
                "passive", target_str, &cls.name, &ov_name, &tags_str, &body_str
            ])?;
            tally.record_fts();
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
                let Some(ov_obj) = skilltree
                    .skill_overrides
                    .get(&override_skill_id.to_string())
                    .and_then(JsonValue::as_object)
                else {
                    bail!(
                        "missing skillOverrides entry {} referenced by ascendancy {} node {}",
                        override_skill_id,
                        asc.id,
                        target_id
                    );
                };

                let (mut merged_obj, ov_name, clean_stats) = merge_passive_override(
                    base_obj,
                    ov_obj,
                    "ascendancy",
                    &cls.name,
                    Some(&asc.id),
                    Some(asc_name),
                    override_skill_id,
                );

                if let Some(ov_cov) = lua_tree
                    .passive_coverage
                    .get(target_str)
                    .and_then(|nc| nc.overrides.get(&asc.id))
                {
                    let mut summary = CoverageStatusCounts::default();
                    for line in &ov_cov.lines {
                        cov_stmt.execute(params![
                            "passive",
                            target_str,
                            &asc.id,
                            &line.line,
                            &line.status
                        ])?;
                        tally.record_coverage("passive", &line.status);
                        match line.status.as_str() {
                            "full" => summary.full += 1,
                            "partial" => summary.partial += 1,
                            "none" => summary.none += 1,
                            _ => {}
                        }
                    }
                    asc_override_cov.full += summary.full;
                    asc_override_cov.partial += summary.partial;
                    asc_override_cov.none += summary.none;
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
                }

                let payload = serde_json::to_string(&merged_obj)?;
                ent_stmt.execute(params!["passive", target_str, &ov_name, &asc.id, &payload])?;
                tally.record_entity("passive");

                let tags_str = build_passive_tags(
                    &merged_obj,
                    Some(&asc.id),
                    &index.asc_id_to_meta,
                    Some(&asc.id),
                );
                let body_str = clean_stats.join("\n");
                fts_stmt.execute(params![
                    "passive", target_str, &asc.id, &ov_name, &tags_str, &body_str
                ])?;
                tally.record_fts();
                counts.ascendancy_overrides += 1;
            }

            let pob_asc = pob_asc_by_internal.get(asc.id.as_str()).map(|(_, a)| *a);
            let direct_nodes = index.asc_nodes_by_id.get(&asc.id);
            let (base_asc_id, start_node_id, node_count, cov_summary) = if let Some(nodes) =
                direct_nodes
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
                    let mut total_cov = asc_override_cov.clone();
                    for &nid in nodes {
                        if !overridden_target_ids.contains(&nid)
                            && let Some(nc) = index.node_cov_by_id.get(&nid)
                        {
                            total_cov.full += nc.full;
                            total_cov.partial += nc.partial;
                            total_cov.none += nc.none;
                        }
                    }
                    total_cov
                };
                (asc.id.clone(), start_id, nodes.len(), cov)
            } else {
                let parent_id = inferred_parent_asc
                    .clone()
                    .unwrap_or_else(|| asc.id.clone());
                let mut effective_nodes = index
                    .asc_nodes_by_id
                    .get(&parent_id)
                    .cloned()
                    .unwrap_or_default();
                let mut total_cov = asc_override_cov.clone();
                for &nid in &effective_nodes {
                    if !overridden_target_ids.contains(&nid)
                        && let Some(nc) = index.node_cov_by_id.get(&nid)
                    {
                        total_cov.full += nc.full;
                        total_cov.partial += nc.partial;
                        total_cov.none += nc.none;
                    }
                }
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
                (parent_id, start_id, effective_nodes.len(), total_cov)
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
            ent_stmt.execute(params![
                "ascendancy",
                &asc.id,
                asc_name,
                &cls.name,
                &payload
            ])?;
            tally.record_entity("ascendancy");

            let tags_str = format!("ascendancy {} {}", cls.name, asc.id);
            let body_str = format!("{} ascendancy for {}", asc_name, cls.name);
            fts_stmt.execute(params![
                "ascendancy",
                &asc.id,
                &cls.name,
                asc_name,
                &tags_str,
                &body_str
            ])?;
            tally.record_fts();
        }
    }

    Ok((playable_classes, ascendancy_count))
}

fn merge_passive_override(
    base_obj: &JsonMap<String, JsonValue>,
    ov_obj: &JsonMap<String, JsonValue>,
    scope_kind: &str,
    class_name: &str,
    ascendancy_id: Option<&str>,
    ascendancy_name: Option<&str>,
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
    merged.insert("override_skill".to_string(), json!(override_skill_id));
    merged.insert("scope_kind".to_string(), json!(scope_kind));
    merged.insert("scope_class".to_string(), json!(class_name));
    if let Some(aid) = ascendancy_id {
        merged.insert("ascendancyId".to_string(), json!(aid));
    }
    if let Some(aname) = ascendancy_name {
        merged.insert("ascendancy_name".to_string(), json!(aname));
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
    let name = merged
        .get("name")
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .to_string();

    (merged, name, clean_stats)
}
