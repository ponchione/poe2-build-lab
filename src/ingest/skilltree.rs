use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, params};
use serde_json::{Map as JsonMap, Value as JsonValue, json};

use crate::db::CoverageStatusCounts;

use super::skilltree_overrides::insert_overrides_and_ascendancies;
use super::skilltree_schema::{
    LuaNodeCoverage, LuaTreeDump, SkilltreeExport, build_passive_tags, compute_passive_mat_cols,
    extract_clean_stats, is_json_true, tally_passive_flags,
};
use super::types::{IngestTally, PassiveCounts};
use super::util::clean_skilltree_stat_text;

pub(super) struct BasePassiveIndex<'a> {
    pub(super) real_nodes: BTreeMap<u32, JsonMap<String, JsonValue>>,
    pub(super) asc_id_to_meta: HashMap<&'a str, (&'a str, &'a str)>,
    pub(super) asc_nodes_by_id: HashMap<String, BTreeSet<u32>>,
    pub(super) asc_start_nodes: HashMap<String, u32>,
    pub(super) asc_cov_counts: HashMap<String, CoverageStatusCounts>,
    pub(super) node_cov_by_id: HashMap<u32, CoverageStatusCounts>,
    pub(super) gem_cov_by_effect: HashMap<String, CoverageStatusCounts>,
}

pub(super) fn granted_skill_cov(
    gem_cov_by_effect: &HashMap<String, CoverageStatusCounts>,
    node: &LuaNodeCoverage,
) -> Result<CoverageStatusCounts> {
    let mut total = CoverageStatusCounts::default();
    for skill_id in &node.granted_skill_ids {
        let Some(cov) = gem_cov_by_effect.get(skill_id) else {
            bail!("passive grants skill {skill_id}, which has no gem row in the index");
        };
        total += cov;
    }
    Ok(total)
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
    tally: &mut IngestTally,
) -> Result<(PassiveCounts, usize, usize)> {
    let mut counts = PassiveCounts::default();

    let mut asc_id_to_meta: HashMap<&str, (&str, &str)> = HashMap::new();
    let mut override_target_ids: HashSet<u32> = HashSet::with_capacity(256);
    for cls in &skilltree.classes {
        for target_str in cls.override_pairs.keys() {
            if let Ok(tid) = target_str.parse::<u32>() {
                override_target_ids.insert(tid);
            }
        }
        for asc in &cls.ascendancies {
            if let Some(asc_name) = asc.name.as_deref()
                && !asc_name.is_empty()
            {
                asc_id_to_meta.insert(asc.id.as_str(), (asc_name, cls.name.as_str()));
            }
            for target_str in asc.override_pairs.keys() {
                if let Ok(tid) = target_str.parse::<u32>() {
                    override_target_ids.insert(tid);
                }
            }
        }
    }

    let real_nodes = collect_real_nodes(std::mem::take(&mut skilltree.nodes), &mut counts)?;
    insert_passive_edges(conn, &real_nodes, tally)?;

    let mut index = BasePassiveIndex {
        real_nodes,
        asc_id_to_meta,
        asc_nodes_by_id: HashMap::new(),
        asc_start_nodes: HashMap::new(),
        asc_cov_counts: HashMap::new(),
        node_cov_by_id: HashMap::new(),
        gem_cov_by_effect: load_gem_cov_by_effect(conn)?,
    };

    insert_base_passives(
        conn,
        lua_tree,
        &override_target_ids,
        &mut index,
        &mut counts,
        tally,
    )?;
    let (playable_classes, ascendancy_count) =
        insert_overrides_and_ascendancies(conn, &skilltree, lua_tree, &index, &mut counts, tally)?;

    Ok((counts, playable_classes, ascendancy_count))
}

fn collect_real_nodes(
    raw_nodes: BTreeMap<String, JsonValue>,
    counts: &mut PassiveCounts,
) -> Result<BTreeMap<u32, JsonMap<String, JsonValue>>> {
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
    tally: &mut IngestTally,
) -> Result<()> {
    let mut edges: BTreeSet<(u32, u32)> = BTreeSet::new();
    for (&u, obj) in real_nodes {
        if is_json_true(obj, "isMastery") {
            continue;
        }
        for field in ["in", "out"] {
            if let Some(arr) = obj.get(field).and_then(JsonValue::as_array) {
                for target_val in arr {
                    let target_id = match target_val {
                        JsonValue::String(s) => s.parse::<u32>().ok(),
                        JsonValue::Number(n) => n.as_u64().and_then(|v| u32::try_from(v).ok()),
                        _ => None,
                    };
                    if let Some(v) = target_id
                        && v != u
                        && let Some(other) = real_nodes.get(&v)
                        && !is_json_true(other, "isMastery")
                    {
                        edges.insert((u.min(v), u.max(v)));
                    }
                }
            }
        }
    }

    let mut edge_stmt =
        conn.prepare("INSERT INTO passive_edges (from_id, to_id) VALUES (?1, ?2)")?;
    for (a, b) in &edges {
        edge_stmt.execute(params![*a, *b])?;
    }
    tally.passive_edges += edges.len();
    Ok(())
}

fn insert_base_passives(
    conn: &Connection,
    lua_tree: &LuaTreeDump,
    override_target_ids: &HashSet<u32>,
    index: &mut BasePassiveIndex<'_>,
    counts: &mut PassiveCounts,
    tally: &mut IngestTally,
) -> Result<()> {
    let mut ent_stmt = conn.prepare(
        "INSERT INTO entities \
         (kind, id, name, scope, json, rank_tier, flags, pob_id, full_name, ascendancy_id, cov_full, cov_partial, cov_none) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
    )?;
    let mut cov_stmt = conn.prepare(
        "INSERT INTO coverage (kind, id, scope, line, status) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    let mut fts_stmt = conn.prepare(
        "INSERT INTO search_fts (kind, id, scope, name, tags, body) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;

    for (&skill_id, base_obj) in &mut index.real_nodes {
        tally_passive_flags(base_obj, counts);

        let id_str = skill_id.to_string();
        let raw_name = base_obj
            .get("name")
            .and_then(JsonValue::as_str)
            .unwrap_or("");
        let name = clean_skilltree_stat_text(raw_name);
        let name_changed = name != raw_name;

        let preserve_base = override_target_ids.contains(&skill_id);
        let mut cloned_buf = if preserve_base {
            Some(base_obj.clone())
        } else {
            None
        };
        let enriched = cloned_buf.as_mut().unwrap_or(base_obj);
        if name_changed {
            enriched.insert("name".to_string(), json!(&name));
        }

        let clean_stats = extract_clean_stats(enriched);
        enriched.insert("clean_stats".to_string(), json!(clean_stats));

        let is_blank_placeholder = name.is_empty()
            && clean_stats.is_empty()
            && !is_json_true(enriched, "isJewelSocket")
            && !is_json_true(enriched, "isMastery")
            && !is_json_true(enriched, "isAscendancyStart")
            && !enriched
                .get("classStartIndex")
                .and_then(JsonValue::as_array)
                .is_some_and(|a| !a.is_empty());
        if is_blank_placeholder {
            enriched.insert("is_blank_placeholder".to_string(), json!(true));
        }

        let asc_id = enriched
            .get("ascendancyId")
            .and_then(JsonValue::as_str)
            .map(ToString::to_string);
        if let Some(ref aid) = asc_id {
            index
                .asc_nodes_by_id
                .entry(aid.clone())
                .or_default()
                .insert(skill_id);
            if is_json_true(enriched, "isAscendancyStart") {
                index.asc_start_nodes.entry(aid.clone()).or_insert(skill_id);
            }
            if let Some((asc_name, cls_name)) = index.asc_id_to_meta.get(aid.as_str()) {
                enriched.insert("ascendancy_name".to_string(), json!(asc_name));
                enriched.insert("ascendancy_class".to_string(), json!(cls_name));
            }
        }

        let mut variant_body_lines: Vec<String> = Vec::new();
        let mut cov_counts = CoverageStatusCounts::default();
        if let Some(node_cov) = lua_tree.passive_coverage.get(&id_str) {
            if node_cov.no_radius {
                enriched.insert("no_radius".to_string(), json!(true));
            }
            if node_cov.contain_jewel_socket {
                enriched.insert("contain_jewel_socket".to_string(), json!(true));
            }
            let mut summary = CoverageStatusCounts::default();
            for line in &node_cov.lines {
                cov_stmt.execute(params!["passive", &id_str, "", &line.line, &line.status])?;
                tally.record_coverage("passive", &line.status);
                match line.status.as_str() {
                    "full" => summary.full += 1,
                    "partial" => summary.partial += 1,
                    "none" => summary.none += 1,
                    _ => {}
                }
            }
            cov_counts = summary.clone();
            let mut asc_summary = summary.clone();
            asc_summary += &granted_skill_cov(&index.gem_cov_by_effect, node_cov)?;
            if let Some(ref aid) = asc_id {
                *index.asc_cov_counts.entry(aid.clone()).or_default() += &asc_summary;
            }
            index.node_cov_by_id.insert(skill_id, asc_summary);
            enriched.insert(
                "coverage_summary".to_string(),
                json!({
                    "unknown": node_cov.unknown,
                    "extra": node_cov.extra,
                    "full": summary.full,
                    "partial": summary.partial,
                    "none": summary.none,
                }),
            );

            let mut variant_ids: Vec<&String> = node_cov.variants.keys().collect();
            variant_ids.sort();
            for eff_id in variant_ids {
                let vcov = &node_cov.variants[eff_id];
                let vscope = format!("variant:{eff_id}");
                if !vcov.name.is_empty() {
                    variant_body_lines.push(vcov.name.clone());
                }
                for line in &vcov.lines {
                    cov_stmt.execute(params![
                        "passive",
                        &id_str,
                        &vscope,
                        &line.line,
                        &line.status
                    ])?;
                    tally.record_coverage("passive", &line.status);
                    variant_body_lines.push(line.line.clone());
                }
            }
        }

        if let Some(veffs) = enriched
            .get_mut("variantEffects")
            .and_then(JsonValue::as_array_mut)
        {
            let lua_variants = lua_tree
                .passive_coverage
                .get(&id_str)
                .map(|nc| &nc.variants);
            for eff in veffs {
                if let Some(eff_obj) = eff.as_object_mut() {
                    if let Some(eff_id) = eff_obj.get("effect").and_then(JsonValue::as_u64)
                        && let Some(vcov) = lua_variants.and_then(|v| v.get(&eff_id.to_string()))
                        && !vcov.name.is_empty()
                    {
                        eff_obj.insert("variant_name".to_string(), json!(&vcov.name));
                    }
                    if let Some(stats) = eff_obj.get("stats").and_then(JsonValue::as_array) {
                        for st in stats {
                            if let Some(s) = st.as_str() {
                                for piece in s.split('\n') {
                                    let cleaned = clean_skilltree_stat_text(piece.trim());
                                    if !cleaned.is_empty() {
                                        variant_body_lines.push(cleaned);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        let (rank_tier, flags) = compute_passive_mat_cols(enriched, &clean_stats);
        let ggg_id = enriched.get("id").and_then(JsonValue::as_str).unwrap_or("");
        let payload = serde_json::to_string(enriched)?;
        ent_stmt.execute(params![
            "passive",
            &id_str,
            &name,
            "",
            &payload,
            rank_tier,
            flags,
            ggg_id,
            "",
            asc_id.as_deref().unwrap_or(""),
            cov_counts.full as i64,
            cov_counts.partial as i64,
            cov_counts.none as i64
        ])?;
        tally.record_entity("passive");

        let tags_str = build_passive_tags(enriched, asc_id.as_deref(), &index.asc_id_to_meta, None);
        let mut body_lines = clean_stats;
        body_lines.extend(variant_body_lines);
        let body_str = body_lines.join("\n");
        fts_stmt.execute(params!["passive", &id_str, "", &name, &tags_str, &body_str])?;
        tally.record_fts();
    }

    Ok(())
}
