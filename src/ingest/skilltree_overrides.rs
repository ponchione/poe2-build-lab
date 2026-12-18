use std::collections::{BTreeSet, HashMap};

use anyhow::{Result, bail};
use rusqlite::{Connection, Statement, params};
use serde_json::{Map as JsonMap, Value as JsonValue, json};

use crate::db::CoverageStatusCounts;

use super::skilltree::{BasePassiveIndex, granted_skill_cov};
use super::skilltree_schema::{
    LuaTreeAscendancy, LuaTreeClass, LuaTreeDump, SkilltreeAscendancy, SkilltreeExport,
    build_passive_tags, compute_passive_mat_cols, extract_clean_stats,
};
use super::types::{IngestTally, PassiveCounts};
use super::util::clean_skilltree_stat_text;

struct OverrideWriter<'a, 'b, 'c> {
    ent: Statement<'a>,
    cov: Statement<'a>,
    fts: Statement<'a>,
    skilltree: &'a SkilltreeExport,
    lua_tree: &'a LuaTreeDump,
    index: &'a BasePassiveIndex<'b>,
    tally: &'c mut IngestTally,
}

impl<'a, 'b, 'c> OverrideWriter<'a, 'b, 'c> {
    fn insert_passive_override(
        &mut self,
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
        let Some(ov_obj) = self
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
        if let Some(ov_cov) = self
            .lua_tree
            .passive_coverage
            .get(target_str)
            .and_then(|nc| nc.overrides.get(scope))
        {
            let mut summary = CoverageStatusCounts::default();
            for line in &ov_cov.lines {
                self.cov.execute(params![
                    "passive",
                    target_str,
                    scope,
                    &line.line,
                    &line.status
                ])?;
                self.tally.record_coverage("passive", &line.status);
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
            ov_summary = Some(summary);
            granted_cov = granted_skill_cov(&self.index.gem_cov_by_effect, ov_cov)?;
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
        let (cf, cp, cn) = ov_summary
            .as_ref()
            .map(|s| (s.full as i64, s.partial as i64, s.none as i64))
            .unwrap_or((0, 0, 0));
        let payload = serde_json::to_string(&merged_obj)?;
        self.ent.execute(params![
            "passive", target_str, &ov_name, scope, &payload, rank_tier, flags, ggg_id, "",
            asc_id_col, cf, cp, cn
        ])?;
        self.tally.record_entity("passive");

        let tags_asc = asc
            .map(|(aid, _)| aid)
            .or_else(|| merged_obj.get("ascendancyId").and_then(JsonValue::as_str));
        let tags_str = build_passive_tags(
            &merged_obj,
            tags_asc,
            &self.index.asc_id_to_meta,
            Some(scope),
        );
        let body_str = clean_stats.join("\n");
        self.fts.execute(params![
            "passive", target_str, scope, &ov_name, &tags_str, &body_str
        ])?;
        self.tally.record_fts();
        Ok(ov_summary.map(|mut summary| {
            summary += &granted_cov;
            summary
        }))
    }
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

    let mut writer = OverrideWriter {
        ent: conn.prepare(
            "INSERT INTO entities \
             (kind, id, name, scope, json, rank_tier, flags, pob_id, full_name, ascendancy_id, cov_full, cov_partial, cov_none) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        )?,
        cov: conn.prepare(
            "INSERT INTO coverage (kind, id, scope, line, status) VALUES (?1, ?2, ?3, ?4, ?5)",
        )?,
        fts: conn.prepare(
            "INSERT INTO search_fts (kind, id, scope, name, tags, body) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?,
        skilltree,
        lua_tree,
        index,
        tally,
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
            writer.insert_passive_override(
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
                if let Some(summary) = writer.insert_passive_override(
                    &cls.name,
                    Some((&asc.id, asc_name)),
                    (target_str, target_id),
                    override_skill_id,
                    base_obj,
                )? {
                    asc_override_cov.full += summary.full;
                    asc_override_cov.partial += summary.partial;
                    asc_override_cov.none += summary.none;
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
            writer.ent.execute(params![
                "ascendancy",
                &asc.id,
                asc_name,
                &cls.name,
                &payload,
                0i64,
                0i64,
                "",
                "",
                &asc.id,
                0i64,
                0i64,
                0i64
            ])?;
            writer.tally.record_entity("ascendancy");

            let tags_str = format!("ascendancy {} {}", cls.name, asc.id);
            let body_str = format!("{asc_name} ascendancy for {}", cls.name);
            writer.fts.execute(params![
                "ascendancy",
                &asc.id,
                &cls.name,
                asc_name,
                &tags_str,
                &body_str
            ])?;
            writer.tally.record_fts();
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
