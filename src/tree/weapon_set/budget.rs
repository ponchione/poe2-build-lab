use std::collections::{BTreeMap, BTreeSet};

use crate::buildspec::BuildSpec;
use crate::optimizer::greedy::{
    assign_deficit_attributes, default_attribute_for_class, set_generic_attribute_choice,
};
use crate::pob::{AttributeChoice, DeltaNodeAdd};
use crate::tree::{PassiveGraph, PointBudgetSummary};

use super::snapshot::WsSnapshot;
use super::types::{CandidateMovePlan, PlannedExpansion, WsExpansionBundle};

pub(super) fn ws_used_for_set(budget: &PointBudgetSummary, ws: u8) -> u32 {
    match ws {
        1 => budget.weapon_set_1_used,
        2 => budget.weapon_set_2_used,
        3 => budget.weapon_set_3_used,
        _ => 0,
    }
}

/// Points available to allocate into `ws` right now without violating §6.4 Rule 3.
pub(super) fn available_ws_points_for_set(budget: &PointBudgetSummary, ws: u8) -> usize {
    let used_ws = ws_used_for_set(budget, ws);
    let per_set_rem = budget.weapon_set_cap.saturating_sub(used_ws);
    let free_up_to_max = budget.max_weapon_set_used.saturating_sub(used_ws);
    let global_rem = budget
        .total_points_cap
        .saturating_sub(budget.total_points_used);
    per_set_rem.min(free_up_to_max + global_rem) as usize
}

/// Budget after moving or adding points. `moves` leave Set 0 for a weapon set, `added` are new.
pub(super) fn budget_after(
    budget: &PointBudgetSummary,
    moves: &[(u8, u32)],
    added: Option<(u8, u32)>,
) -> PointBudgetSummary {
    let mut next = budget.clone();
    let moved: u32 = moves.iter().map(|&(_, n)| n).sum();
    next.main_set0_used = next.main_set0_used.saturating_sub(moved);
    for (ws, n) in moves.iter().copied().chain(added) {
        match ws {
            1 => next.weapon_set_1_used += n,
            2 => next.weapon_set_2_used += n,
            3 => next.weapon_set_3_used += n,
            _ => {}
        }
    }
    next.max_weapon_set_used = next
        .weapon_set_1_used
        .max(next.weapon_set_2_used)
        .max(next.weapon_set_3_used);
    next.total_points_used = next.main_set0_used + next.max_weapon_set_used;
    next
}

pub(super) fn move_nodes_set0_to_ws(spec: &mut BuildSpec, node_ids: &[u32], target_ws: u8) {
    let move_set: BTreeSet<u32> = node_ids.iter().copied().collect();
    spec.tree.nodes.retain(|nid| !move_set.contains(nid));
    add_nodes_to_ws(spec, node_ids, target_ws);
}

fn add_nodes_to_ws(spec: &mut BuildSpec, node_ids: &[u32], target_ws: u8) {
    let dest = match target_ws {
        1 => &mut spec.tree.weapon_set_1,
        2 => &mut spec.tree.weapon_set_2,
        3 => &mut spec.tree.weapon_set_3,
        _ => return,
    };
    for &nid in node_ids {
        if !dest.contains(&nid) {
            dest.push(nid);
        }
    }
    dest.sort_unstable();
}

pub(super) fn ws_bundle_add_nodes_and_attrs(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    target_ws: u8,
    bundle: &WsExpansionBundle,
    ws_snap: &WsSnapshot,
) -> (Vec<DeltaNodeAdd>, BTreeMap<u32, AttributeChoice>) {
    let chosen_attrs = assign_deficit_attributes(
        &bundle.generic_attribute_nodes,
        ws_snap.req_str - ws_snap.str_val,
        ws_snap.req_dex - ws_snap.dex_val,
        ws_snap.req_int - ws_snap.int_val,
        default_attribute_for_class(graph, &spec.character.class),
    );
    let add_nodes = bundle
        .node_ids
        .iter()
        .copied()
        .map(|nid| match chosen_attrs.get(&nid) {
            Some(&choice) => DeltaNodeAdd::with_attribute(nid, target_ws, choice.as_str()),
            None => DeltaNodeAdd::new(nid, target_ws),
        })
        .collect();
    (add_nodes, chosen_attrs)
}

pub(super) fn add_expansion_to_ws(spec: &mut BuildSpec, expansion: &PlannedExpansion) {
    add_nodes_to_ws(spec, &expansion.bundle.node_ids, expansion.target_ws);
    let attrs = &mut spec.tree.attributes;
    for (&nid, &choice) in &expansion.chosen_attributes {
        if !attrs.str.contains(&nid) && !attrs.dex.contains(&nid) && !attrs.int.contains(&nid) {
            set_generic_attribute_choice(attrs, nid, choice);
        }
    }
    attrs.str.sort_unstable();
    attrs.dex.sort_unstable();
    attrs.int.sort_unstable();
}

pub(super) fn projected_total_points_after_plan(
    graph: &PassiveGraph,
    budget: &PointBudgetSummary,
    plan: &CandidateMovePlan,
) -> u32 {
    let cost = |ids: &[u32]| graph.paid_main_node_count(ids.iter().copied());
    let moves: Vec<(u8, u32)> = plan
        .moves
        .iter()
        .map(|(ws, ids)| (*ws, cost(ids)))
        .collect();
    let added = plan
        .expansion
        .as_ref()
        .map(|e| (e.target_ws, cost(&e.bundle.node_ids)));
    budget_after(budget, &moves, added).total_points_used
}
