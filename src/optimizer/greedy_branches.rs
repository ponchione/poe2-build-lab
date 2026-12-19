use std::collections::{BTreeMap, BTreeSet, VecDeque};

use anyhow::{Context, Result};

use crate::buildspec::BuildSpec;
use crate::guardrails::primary_skill_group_for_ws;
use crate::pob::{DeltaOverride, PobSupervisor};
use crate::tree::item_effects::collect_radius_allocatable_set0_nodes;
use crate::tree::{EngineTreeGrants, PassiveGraph, PassiveNode};

use super::greedy::{BossViewContext, normalize_generic_attributes};
use super::objective::{
    ObjectiveFlags, ObjectiveMetrics, ObjectiveOutputs, evaluate_outputs_objective_fast,
};
use super::output_proj::objective_delta_opts;

#[derive(Debug, Clone)]
pub(crate) struct RemovableBranch {
    pub(crate) root_node_id: u32,
    pub(crate) node_ids: Vec<u32>,
    pub(crate) point_cost: u32,
}

pub(crate) fn enumerate_removable_set0_branches(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    grants: &EngineTreeGrants,
    protected_nodes: &BTreeSet<u32>,
    max_branch_size: usize,
) -> Vec<RemovableBranch> {
    if max_branch_size == 0 {
        return Vec::new();
    }
    let Some(class_info) = graph.class(&spec.character.class) else {
        return Vec::new();
    };
    let dense_len = graph.dense_len();
    let mut main_root_indices: Vec<u16> = graph
        .node_idx(class_info.start_node_id)
        .into_iter()
        .collect();
    for &alt in &grants.alternate_class_start_nodes {
        if graph.node(alt).is_some_and(PassiveNode::is_class_start)
            && let Some(idx) = graph.node_idx(alt)
            && !main_root_indices.contains(&idx)
        {
            main_root_indices.push(idx);
        }
    }

    let ws_sets: [BTreeSet<u32>; 3] = [
        spec.tree.weapon_set_1.iter().copied().collect(),
        spec.tree.weapon_set_2.iter().copied().collect(),
        spec.tree.weapon_set_3.iter().copied().collect(),
    ];
    let ws_non_zero: BTreeSet<u32> = ws_sets.iter().flatten().copied().collect();
    let set0_main: BTreeSet<u32> = spec
        .tree
        .nodes
        .iter()
        .copied()
        .filter(|&nid| {
            !ws_non_zero.contains(&nid)
                && graph.node(nid).is_some_and(|n| {
                    n.ascendancy_id.is_none() && !n.is_start_node() && !n.is_blighted
                })
        })
        .collect();

    let mut set0_mask = vec![false; dense_len];
    let mut set0_pairs: Vec<(u32, u16)> = Vec::with_capacity(set0_main.len());
    for &nid in &set0_main {
        if let Some(idx) = graph.node_idx(nid) {
            set0_mask[idx as usize] = true;
            set0_pairs.push((nid, idx));
        }
    }

    let mut stamps = vec![0u32; dense_len];
    let mut cur_stamp = 1u32;
    let mut queue: VecDeque<u16> = VecDeque::with_capacity(set0_pairs.len() + 8);
    dense_bfs(
        graph,
        &main_root_indices,
        &mut stamps,
        cur_stamp,
        &mut queue,
        |i| set0_mask[i as usize],
    );

    let mut conn_mask = vec![false; dense_len];
    let mut conn_pairs: Vec<(u32, u16)> = Vec::with_capacity(set0_pairs.len());
    let mut unconn_pairs: Vec<(u32, u16)> = Vec::new();
    for &(nid, idx) in &set0_pairs {
        if stamps[idx as usize] == cur_stamp {
            conn_mask[idx as usize] = true;
            conn_pairs.push((nid, idx));
        } else {
            unconn_pairs.push((nid, idx));
        }
    }

    let mut protected = protected_nodes.clone();
    let unconn_ids: BTreeSet<u32> = unconn_pairs.iter().map(|&(nid, _)| nid).collect();
    let all_alloc_and_roots: BTreeSet<u32> = std::iter::once(class_info.start_node_id)
        .chain(grants.alternate_class_start_nodes.iter().copied())
        .chain(spec.tree.nodes.iter().copied())
        .chain(ws_non_zero.iter().copied())
        .collect();
    for &nid in &set0_main {
        if let Some(n) = graph.node(nid) {
            let enables_unconn_radius =
                !unconn_ids.is_empty() && (n.is_keystone || n.is_jewel_socket) && {
                    let mut set0_wo = set0_main.clone();
                    set0_wo.remove(&nid);
                    let mut all_wo = all_alloc_and_roots.clone();
                    all_wo.remove(&nid);
                    let rad_wo =
                        collect_radius_allocatable_set0_nodes(graph, spec, &set0_wo, &all_wo);
                    unconn_ids.iter().any(|u| !rad_wo.contains(u))
                };
            if n.grants_additional_weapon_set
                || !n.alternate_class_starts.is_empty()
                || n.passive_points_granted != 0
                || n.granted_passive_points > 0
                || n.weapon_passive_points_granted > 0
                || n.allocate_from_keystone_radius_index.is_some()
                || n.is_multiple_choice
                || n.is_multiple_choice_option
                || n.is_multiple_choice_variant
                || enables_unconn_radius
            {
                protected.insert(nid);
            }
        }
    }

    let mut ext_deps: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    let mut seen_all: BTreeSet<u32> = BTreeSet::new();
    for &nid in spec.tree.nodes.iter().chain(ws_non_zero.iter()) {
        if !seen_all.insert(nid) {
            continue;
        }
        if let Some(n) = graph.node(nid) {
            for &r in &n.unlock_constraint_nodes {
                ext_deps.entry(r).or_default().push(nid);
            }
            if let Some(vr) = n.variant_requirement {
                ext_deps.entry(vr.parent_node_id).or_default().push(nid);
            }
            if let Some(p) = n.multiple_choice_parent {
                ext_deps.entry(p).or_default().push(nid);
            }
        }
    }

    let mut ws_masks: Vec<Vec<bool>> = Vec::new();
    let mut conn_ws: Vec<Vec<u16>> = Vec::new();
    for ws in &ws_sets {
        if ws.is_empty() {
            continue;
        }
        let mut mask = vec![false; dense_len];
        let mut ids = Vec::with_capacity(ws.len());
        for &nid in ws {
            if let Some(idx) = graph.node_idx(nid) {
                mask[idx as usize] = true;
                ids.push(idx);
            }
        }
        cur_stamp += 1;
        dense_bfs(
            graph,
            &main_root_indices,
            &mut stamps,
            cur_stamp,
            &mut queue,
            |i| conn_mask[i as usize] || mask[i as usize],
        );
        let c_ids: Vec<u16> = ids
            .into_iter()
            .filter(|&i| stamps[i as usize] == cur_stamp)
            .collect();
        if !c_ids.is_empty() {
            ws_masks.push(mask);
            conn_ws.push(c_ids);
        }
    }

    let mut branch_mask = vec![false; dense_len];
    let mut seen_branches: BTreeSet<Vec<u32>> = BTreeSet::new();
    let mut out: Vec<RemovableBranch> = Vec::new();

    for &(root_u, root_idx) in &conn_pairs {
        if protected.contains(&root_u) {
            continue;
        }
        cur_stamp += 1;
        dense_bfs(
            graph,
            &main_root_indices,
            &mut stamps,
            cur_stamp,
            &mut queue,
            |i| i != root_idx && conn_mask[i as usize],
        );
        let mut node_ids: Vec<u32> = Vec::new();
        let mut node_idxs: Vec<u16> = Vec::new();
        let mut bad = false;
        for &(nid, idx) in &conn_pairs {
            if stamps[idx as usize] != cur_stamp {
                if node_ids.len() >= max_branch_size || protected.contains(&nid) {
                    bad = true;
                    break;
                }
                node_ids.push(nid);
                node_idxs.push(idx);
            }
        }
        if bad || node_ids.is_empty() || !seen_branches.insert(node_ids.clone()) {
            continue;
        }
        for &idx in &node_idxs {
            branch_mask[idx as usize] = true;
        }
        let mut ok = !has_external_dep(graph, &node_ids, &ext_deps, &branch_mask);
        if ok {
            for (mask, c_ids) in ws_masks.iter().zip(conn_ws.iter()) {
                cur_stamp += 1;
                dense_bfs(
                    graph,
                    &main_root_indices,
                    &mut stamps,
                    cur_stamp,
                    &mut queue,
                    |i| (conn_mask[i as usize] && !branch_mask[i as usize]) || mask[i as usize],
                );
                if !c_ids.iter().all(|&i| stamps[i as usize] == cur_stamp) {
                    ok = false;
                    break;
                }
            }
        }
        for &idx in &node_idxs {
            branch_mask[idx as usize] = false;
        }
        if ok {
            let point_cost = branch_point_cost(graph, &node_ids);
            if point_cost > 0 {
                out.push(RemovableBranch {
                    root_node_id: root_u,
                    node_ids,
                    point_cost,
                });
            }
        }
    }

    for &(nid, idx) in &unconn_pairs {
        if protected.contains(&nid) {
            continue;
        }
        let node_ids = vec![nid];
        branch_mask[idx as usize] = true;
        let ok = !has_external_dep(graph, &node_ids, &ext_deps, &branch_mask);
        branch_mask[idx as usize] = false;
        if ok && seen_branches.insert(node_ids.clone()) {
            let point_cost = branch_point_cost(graph, &node_ids);
            if point_cost > 0 {
                out.push(RemovableBranch {
                    root_node_id: nid,
                    node_ids,
                    point_cost,
                });
            }
        }
    }

    out.sort_by(|a, b| {
        a.node_ids
            .len()
            .cmp(&b.node_ids.len())
            .then_with(|| a.node_ids.cmp(&b.node_ids))
    });
    out
}

fn has_external_dep(
    graph: &PassiveGraph,
    node_ids: &[u32],
    ext_deps: &BTreeMap<u32, Vec<u32>>,
    branch_mask: &[bool],
) -> bool {
    node_ids.iter().any(|nid| {
        ext_deps.get(nid).is_some_and(|deps| {
            deps.iter().any(|dep| {
                !graph
                    .node_idx(*dep)
                    .is_some_and(|i| branch_mask[i as usize])
            })
        })
    })
}

fn branch_point_cost(graph: &PassiveGraph, node_ids: &[u32]) -> u32 {
    node_ids
        .iter()
        .filter(|&&id| {
            graph
                .node(id)
                .is_some_and(|n| !n.is_free && !n.is_start_node())
        })
        .count() as u32
}

fn dense_bfs<F>(
    graph: &PassiveGraph,
    roots: &[u16],
    stamps: &mut [u32],
    stamp: u32,
    queue: &mut VecDeque<u16>,
    can_visit: F,
) where
    F: Fn(u16) -> bool,
{
    queue.clear();
    for &r in roots {
        if stamps[r as usize] != stamp {
            stamps[r as usize] = stamp;
            queue.push_back(r);
        }
    }
    while let Some(u) = queue.pop_front() {
        for &v in graph.neighbor_indices(u) {
            if stamps[v as usize] != stamp && can_visit(v) {
                stamps[v as usize] = stamp;
                queue.push_back(v);
            }
        }
    }
}

pub(crate) fn apply_branch_removal(
    graph: &PassiveGraph,
    spec: &mut BuildSpec,
    remove_ids: &[u32],
    initial_user_jewels: &BTreeSet<u32>,
    bench_sockets: &mut Vec<u32>,
) {
    let rem_set: BTreeSet<u32> = remove_ids.iter().copied().collect();
    spec.tree.nodes.retain(|id| !rem_set.contains(id));
    let mut removed_item_keys: BTreeSet<String> = BTreeSet::new();
    for &sid in &rem_set {
        if !initial_user_jewels.contains(&sid)
            && let Some(key) = spec.tree.jewels.remove(&sid)
        {
            removed_item_keys.insert(key);
        }
    }
    if !removed_item_keys.is_empty() {
        spec.items.retain(|it| !removed_item_keys.contains(&it.key));
        bench_sockets.retain(|sid| !rem_set.contains(sid));
    }
    normalize_generic_attributes(graph, spec);
}

pub(crate) fn eval_branch_removals(
    sup: &mut PobSupervisor,
    spec: &BuildSpec,
    boss_ctx: &BossViewContext<'_>,
    include_minion: bool,
    base_metrics: &ObjectiveMetrics,
    branches: &[RemovableBranch],
) -> Result<(Vec<ObjectiveMetrics>, usize)> {
    if branches.is_empty() {
        return Ok((Vec::new(), 0));
    }
    let primary_ws = spec.character.weapon_set.clamp(1, 3);
    let primary_group = primary_skill_group_for_ws(spec, primary_ws);
    let overrides: Vec<DeltaOverride> = branches
        .iter()
        .map(|b| DeltaOverride {
            remove_nodes: Some(b.node_ids.clone()),
            weapon_set: Some(primary_ws),
            main_socket_group: Some(primary_group),
            use_full_dps: Some(true),
            ..Default::default()
        })
        .collect();
    let eval_count = overrides.len();
    let results = sup
        .delta_with_options(&overrides, &objective_delta_opts(include_minion, false))
        .context("Tier A delta batch failed during branch removal evaluation")?;
    let mut out = Vec::with_capacity(results.len());
    for res in &results {
        let m = evaluate_outputs_objective_fast(
            spec,
            boss_ctx.profile,
            boss_ctx.floors,
            boss_ctx.keys,
            ObjectiveOutputs {
                outputs: &res.outputs,
                non_finite: &res.non_finite_outputs,
                minion_outputs: res.minion_outputs.as_ref(),
            },
            ObjectiveFlags {
                clear_primary_dps_none: (spec.objective.clear_dps_floor > 0.0)
                    .then_some(base_metrics.clear_primary_dps),
                has_claimed_mana_sustain: boss_ctx.has_claimed_mana,
                has_claimed_life_sustain: boss_ctx.has_claimed_life,
                keys_validated: true,
            },
        )?;
        out.push(m);
    }
    Ok((out, eval_count))
}
