use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use anyhow::{Context, Result};

use crate::config::WorkspacePaths;
use crate::db::skilltree_data_path;
use crate::ingest::{PobTreeJson, parse_granted_passive_points_from_stats, pob2_tree_json_path};

use super::graph::PassiveGraph;
use super::raw_tree::{
    FlexU32, RawPassiveNode, RawSkilltreeExport, RawSkilltreeGroup, RawUnlockConstraint,
    RawVariantEffect,
};

type FileStamp = (u64, SystemTime);
type CachedGraphKey = (PathBuf, Option<PathBuf>);
type CachedGraphVal = ((FileStamp, Option<FileStamp>), Arc<PassiveGraph>);

fn graph_cache() -> &'static Mutex<HashMap<CachedGraphKey, CachedGraphVal>> {
    static CACHE: OnceLock<Mutex<HashMap<CachedGraphKey, CachedGraphVal>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn file_stamp(path: &Path) -> Result<FileStamp> {
    let meta = fs::metadata(path)
        .with_context(|| format!("failed to stat passive tree data {}", path.display()))?;
    Ok((
        meta.len(),
        meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
    ))
}

pub(crate) fn load_cached_graph_for_workspace(paths: &WorkspacePaths) -> Result<Arc<PassiveGraph>> {
    let data_path = skilltree_data_path(paths);
    let pob_path = pob2_tree_json_path(paths);
    let pob_opt = pob_path.is_file().then_some(pob_path.as_path());
    load_cached_graph_pair(&data_path, pob_opt)
}

pub(crate) fn load_cached_graph_pair(
    data_path: &Path,
    pob_path: Option<&Path>,
) -> Result<Arc<PassiveGraph>> {
    let data_canon = fs::canonicalize(data_path).unwrap_or_else(|_| data_path.to_path_buf());
    let pob_canon = pob_path.map(|p| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()));
    let data_stamp = file_stamp(&data_canon)?;
    let pob_stamp = match pob_canon.as_deref() {
        Some(p) => Some(file_stamp(p)?),
        None => None,
    };
    let key = (data_canon.clone(), pob_canon.clone());
    let stamp = (data_stamp, pob_stamp);
    if let Ok(guard) = graph_cache().lock()
        && let Some((cached_stamp, graph)) = guard.get(&key)
        && *cached_stamp == stamp
    {
        return Ok(Arc::clone(graph));
    }
    let data_bytes = fs::read(&data_canon)
        .with_context(|| format!("failed to read passive tree data {}", data_path.display()))?;
    let parsed = Arc::new(
        PassiveGraph::from_data_json_and_pob_tree_path(&data_bytes, pob_canon.as_deref())
            .with_context(|| {
                format!("failed to parse passive tree data {}", data_path.display())
            })?,
    );
    if let Ok(mut guard) = graph_cache().lock() {
        guard.insert(key, (stamp, Arc::clone(&parsed)));
    }
    Ok(parsed)
}

/// Reconcile a parsed `RawSkilltreeExport` (`poe2-skilltree-export/data.json`) against PoB2's
/// authoritative `TreeData/1_0/tree.json` so `PassiveGraph` matches live PoB2 `spec.nodes`,
/// `spec.nodes[*].linked`, and `nodesInRadius` 1:1.
pub(crate) fn reconcile_raw_tree_with_pob(raw: &mut RawSkilltreeExport, pob: &PobTreeJson) {
    let numeric = pob.numeric_nodes();
    let asc_map = pob.ascendancy_name_to_internal_id();
    let mc_parents = pob.multiple_choice_parents(&numeric);
    let valid_ids: HashSet<u32> = numeric.keys().copied().collect();

    for (idx, g_opt) in pob.groups.iter().enumerate() {
        if let Some(g) = g_opt
            && let Ok(gid) = u32::try_from(idx + 1)
        {
            raw.groups.insert(gid, RawSkilltreeGroup { x: g.x, y: g.y });
        }
    }

    let mut incoming: HashMap<u32, Vec<u32>> = HashMap::new();
    for (&u, pnode) in &numeric {
        for conn in &pnode.connections {
            if conn.id != u && valid_ids.contains(&conn.id) {
                incoming.entry(conn.id).or_default().push(u);
            }
        }
    }

    raw.nodes.retain(|(id, _)| valid_ids.contains(id));

    let mut by_id: HashMap<u32, usize> = HashMap::with_capacity(raw.nodes.len());
    for (idx, (id, _)) in raw.nodes.iter().enumerate() {
        by_id.insert(*id, idx);
    }

    for (&nid, pnode) in &numeric {
        let out_edges: Vec<FlexU32> = pnode
            .connections
            .iter()
            .filter(|c| c.id != nid && valid_ids.contains(&c.id))
            .map(|c| FlexU32::Num(u64::from(c.id)))
            .collect();
        let in_edges: Vec<FlexU32> = incoming
            .get(&nid)
            .map(|vs| vs.iter().map(|&v| FlexU32::Num(u64::from(v))).collect())
            .unwrap_or_default();

        if let Some(&slot) = by_id.get(&nid) {
            let rn = &mut raw.nodes[slot].1;
            rn.out_edges = out_edges;
            rn.in_edges = in_edges;
            rn.is_free = pnode.is_free_allocate;
            rn.is_multiple_choice = pnode.is_multiple_choice;
            rn.is_multiple_choice_option = pnode.is_multiple_choice_option;
            rn.is_multiple_choice_variant = pnode.is_multiple_choice_variant;
            if !pnode.is_multiple_choice_variant {
                rn.variant_effects.clear();
            }
            if let Some(&pid) = mc_parents.get(&nid) {
                rn.multiple_choice_parent = Some(FlexU32::Num(u64::from(pid)));
            }
            if let Some(g) = pnode.group {
                rn.group = Some(FlexU32::Num(u64::from(g)));
            }
            if let Some(o) = pnode.orbit {
                rn.orbit = Some(FlexU32::Num(u64::from(o)));
            }
            if let Some(oi) = pnode.orbit_index {
                rn.orbit_index = Some(FlexU32::Num(u64::from(oi)));
            }
            continue;
        }

        let variant_effects = if pnode.is_multiple_choice_variant {
            pnode
                .variant_options()
                .into_iter()
                .map(|opt| RawVariantEffect {
                    effect: Some(FlexU32::Num(u64::from(opt.effect_id))),
                    name: Some(opt.name),
                    stats: Some(opt.stats),
                })
                .collect()
        } else {
            Vec::new()
        };

        let unlock_constraint = pnode.unlock_constraint.as_ref().map(|uc| {
            let asc = uc
                .ascendancy
                .as_deref()
                .map(|a| asc_map.get(a).cloned().unwrap_or_else(|| a.to_string()));
            RawUnlockConstraint {
                ascendancy: asc,
                nodes: uc
                    .nodes
                    .iter()
                    .map(|&n| FlexU32::Num(u64::from(n)))
                    .collect(),
            }
        });

        let (x, y) = pob
            .node_position(pnode)
            .map_or((None, None), |(px, py)| (Some(px), Some(py)));

        let new_node = RawPassiveNode {
            id: pnode.string_id.clone(),
            name: pnode.name.clone(),
            ascendancy_id: pnode
                .ascendancy_name
                .as_deref()
                .and_then(|aname| asc_map.get(aname).cloned()),
            class_start_index: None,
            is_ascendancy_start: pnode.is_ascendancy_start,
            is_notable: pnode.is_notable,
            is_keystone: pnode.is_keystone,
            is_jewel_socket: pnode.is_jewel_socket,
            is_mastery: pnode.is_only_image,
            is_generic_attribute: pnode.is_attribute,
            is_blighted: false,
            is_free: pnode.is_free_allocate,
            is_multiple_choice: pnode.is_multiple_choice,
            is_multiple_choice_option: pnode.is_multiple_choice_option,
            multiple_choice_parent: mc_parents.get(&nid).map(|&p| FlexU32::Num(u64::from(p))),
            is_multiple_choice_variant: pnode.is_multiple_choice_variant,
            variant_effects,
            unlock_constraint,
            granted_passive_points: parse_granted_passive_points_from_stats(&pnode.stats)
                .map(|v| FlexU32::Num(u64::from(v))),
            weapon_passive_points_granted: None,
            passive_points_granted: None,
            stats: pnode.stats.clone(),
            recipe: pnode.recipe.clone(),
            x,
            y,
            in_edges,
            out_edges,
            group: pnode.group.map(|g| FlexU32::Num(u64::from(g))),
            orbit: pnode.orbit.map(|o| FlexU32::Num(u64::from(o))),
            orbit_index: pnode.orbit_index.map(|oi| FlexU32::Num(u64::from(oi))),
        };
        raw.nodes.push((nid, new_node));
    }
}
