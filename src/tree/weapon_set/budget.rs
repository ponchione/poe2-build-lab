use std::collections::{BTreeMap, BTreeSet};

use crate::buildspec::BuildSpec;
use crate::optimizer::greedy::{
    assign_deficit_attributes, default_attribute_for_class, set_generic_attribute_choice,
};
use crate::pob::{AttributeChoice, DeltaNodeAdd};
use crate::tree::{PassiveGraph, PointBudgetSummary};

use super::snapshot::WsSnapshot;
use super::types::{CandidateMovePlan, WsExpansionBundle};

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

/// Points available to allocate into `other_ws` AFTER moving `moved_len` nodes from Set 0 to `moved_to_ws`.
pub(super) fn available_ws_points_after_move(
    budget: &PointBudgetSummary,
    moved_to_ws: u8,
    moved_len: u32,
    other_ws: u8,
) -> usize {
    let new_m = budget.main_set0_used.saturating_sub(moved_len);
    let new_w1 = budget.weapon_set_1_used + if moved_to_ws == 1 { moved_len } else { 0 };
    let new_w2 = budget.weapon_set_2_used + if moved_to_ws == 2 { moved_len } else { 0 };
    let new_w3 = budget.weapon_set_3_used + if moved_to_ws == 3 { moved_len } else { 0 };
    let new_max_w = new_w1.max(new_w2).max(new_w3);
    let new_total = new_m + new_max_w;

    let other_used = match other_ws {
        1 => new_w1,
        2 => new_w2,
        3 => new_w3,
        _ => 0,
    };
    let per_set_rem = budget.weapon_set_cap.saturating_sub(other_used);
    let free_up_to_max = new_max_w.saturating_sub(other_used);
    let global_rem = budget.total_points_cap.saturating_sub(new_total);
    per_set_rem.min(free_up_to_max + global_rem) as usize
}

pub(super) fn move_nodes_set0_to_ws(spec: &mut BuildSpec, node_ids: &[u32], target_ws: u8) {
    let move_set: BTreeSet<u32> = node_ids.iter().copied().collect();
    spec.tree.nodes.retain(|nid| !move_set.contains(nid));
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
    let fallback = default_attribute_for_class(graph, &spec.character.class);
    let chosen_attrs = if bundle.generic_attribute_nodes.is_empty() {
        BTreeMap::new()
    } else {
        assign_deficit_attributes(
            &bundle.generic_attribute_nodes,
            (ws_snap.req_str - ws_snap.str_val).max(0.0),
            (ws_snap.req_dex - ws_snap.dex_val).max(0.0),
            (ws_snap.req_int - ws_snap.int_val).max(0.0),
            fallback,
        )
    };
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

pub(super) fn add_bundle_to_ws(
    spec: &mut BuildSpec,
    graph: &PassiveGraph,
    target_ws: u8,
    bundle: &WsExpansionBundle,
    chosen_attributes: &BTreeMap<u32, AttributeChoice>,
    ws_snap: &WsSnapshot,
) {
    let dest = match target_ws {
        1 => &mut spec.tree.weapon_set_1,
        2 => &mut spec.tree.weapon_set_2,
        3 => &mut spec.tree.weapon_set_3,
        _ => return,
    };
    for &nid in &bundle.node_ids {
        if !dest.contains(&nid) {
            dest.push(nid);
        }
    }
    dest.sort_unstable();

    let fallback = default_attribute_for_class(graph, &spec.character.class);
    let unconfigured: Vec<u32> = bundle
        .generic_attribute_nodes
        .iter()
        .copied()
        .filter(|id| {
            !spec.tree.attributes.str.contains(id)
                && !spec.tree.attributes.dex.contains(id)
                && !spec.tree.attributes.int.contains(id)
        })
        .collect();

    let fallback_map = assign_deficit_attributes(
        &unconfigured,
        (ws_snap.req_str - ws_snap.str_val).max(0.0),
        (ws_snap.req_dex - ws_snap.dex_val).max(0.0),
        (ws_snap.req_int - ws_snap.int_val).max(0.0),
        fallback,
    );

    for attr_nid in unconfigured {
        let choice = chosen_attributes
            .get(&attr_nid)
            .copied()
            .or_else(|| fallback_map.get(&attr_nid).copied())
            .unwrap_or(fallback);
        set_generic_attribute_choice(&mut spec.tree.attributes, attr_nid, choice);
    }
    spec.tree.attributes.str.sort_unstable();
    spec.tree.attributes.dex.sort_unstable();
    spec.tree.attributes.int.sort_unstable();
}

pub(super) fn non_free_node_count(graph: &PassiveGraph, node_ids: &[u32]) -> u32 {
    node_ids
        .iter()
        .filter(|&&nid| {
            graph
                .node(nid)
                .is_some_and(|n| !n.is_free && !n.is_start_node())
        })
        .count() as u32
}

pub(super) fn projected_total_points_after_plan(
    graph: &PassiveGraph,
    budget: &PointBudgetSummary,
    plan: &CandidateMovePlan,
) -> u32 {
    let mut main = budget.main_set0_used;
    let mut w1 = budget.weapon_set_1_used;
    let mut w2 = budget.weapon_set_2_used;
    let mut w3 = budget.weapon_set_3_used;
    let mut add_to_ws = |ws: u8, n: u32| match ws {
        1 => w1 += n,
        2 => w2 += n,
        3 => w3 += n,
        _ => {}
    };
    match plan {
        CandidateMovePlan::Expand {
            target_ws, bundle, ..
        } => {
            add_to_ws(*target_ws, non_free_node_count(graph, &bundle.node_ids));
        }
        CandidateMovePlan::PureMove {
            target_ws, branch, ..
        } => {
            let moved = non_free_node_count(graph, &branch.node_ids);
            main = main.saturating_sub(moved);
            add_to_ws(*target_ws, moved);
        }
        CandidateMovePlan::PairedSplit {
            moved_to_ws,
            branch,
            added_to_ws,
            bundle,
            ..
        } => {
            let moved = non_free_node_count(graph, &branch.node_ids);
            let added = non_free_node_count(graph, &bundle.node_ids);
            main = main.saturating_sub(moved);
            add_to_ws(*moved_to_ws, moved);
            add_to_ws(*added_to_ws, added);
        }
        CandidateMovePlan::DualSplit {
            ws_a,
            branch_a,
            ws_b,
            branch_b,
            ..
        } => {
            let moved_a = non_free_node_count(graph, &branch_a.node_ids);
            let moved_b = non_free_node_count(graph, &branch_b.node_ids);
            main = main.saturating_sub(moved_a + moved_b);
            add_to_ws(*ws_a, moved_a);
            add_to_ws(*ws_b, moved_b);
        }
    }
    main + w1.max(w2).max(w3)
}
