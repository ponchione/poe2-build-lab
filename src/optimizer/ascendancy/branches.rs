use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::tree::{AscendancyTreeInfo, PassiveGraph, PassiveNode};

pub(super) fn is_duelist_weapon_mastery(graph: &PassiveGraph, nid: u32) -> bool {
    graph
        .node(nid)
        .is_some_and(PassiveNode::is_duelist_weapon_mastery)
}

pub(super) fn max_duelist_weapon_masteries(graph: &PassiveGraph, nodes: &BTreeSet<u32>) -> usize {
    if nodes.iter().any(|&nid| {
        graph
            .node(nid)
            .is_some_and(|n| n.grants_additional_weapon_set)
    }) {
        3
    } else {
        2
    }
}

/// Multiple-choice nodes in `alloc` that already have an option allocated.
pub(super) fn chosen_multiple_choice_parents(
    graph: &PassiveGraph,
    alloc: &BTreeSet<u32>,
) -> BTreeSet<u32> {
    alloc
        .iter()
        .filter_map(|&nid| graph.node(nid)?.multiple_choice_parent)
        .collect()
}

/// Whether `alloc` and the chosen `variants` meet the node's variant and unlock requirements.
pub(super) fn requirements_met(
    node: &PassiveNode,
    asc: &AscendancyTreeInfo,
    alloc: &BTreeSet<u32>,
    variants: &BTreeMap<u32, u32>,
) -> bool {
    node.variant_requirement.is_none_or(|vr| {
        alloc.contains(&vr.parent_node_id)
            && variants.get(&vr.parent_node_id) == Some(&vr.effect_id)
    }) && node
        .unlock_constraint_nodes
        .iter()
        .all(|req| *req == asc.start_node_id || alloc.contains(req))
}

pub(super) struct AscBranchQuery<'a> {
    pub graph: &'a PassiveGraph,
    pub asc: &'a AscendancyTreeInfo,
    pub allowed: &'a BTreeSet<u32>,
    pub gating_variants: &'a BTreeSet<(u32, u32)>,
    pub locked_variants: &'a BTreeMap<u32, u32>,
}

pub(super) fn enumerate_next_ascendancy_branches_impl(
    q: &AscBranchQuery<'_>,
    alloc: &BTreeSet<u32>,
    variants: &BTreeMap<u32, u32>,
    remaining: u32,
) -> Vec<(Vec<u32>, BTreeMap<u32, u32>)> {
    let (graph, asc, allowed, gating_variants, locked_variants) = (
        q.graph,
        q.asc,
        q.allowed,
        q.gating_variants,
        q.locked_variants,
    );
    let used_mc_parents = chosen_multiple_choice_parents(graph, alloc);

    let mut dist: BTreeMap<u32, u32> = BTreeMap::new();
    let mut parent: BTreeMap<u32, u32> = BTreeMap::new();
    let mut queue: VecDeque<u32> = VecDeque::new();

    dist.insert(asc.start_node_id, 0);
    queue.push_back(asc.start_node_id);
    for &nid in alloc {
        dist.insert(nid, 0);
        queue.push_back(nid);
    }

    while let Some(u) = queue.pop_front() {
        let d = dist[&u];
        for &v in graph.neighbors(u) {
            if dist.contains_key(&v) || !allowed.contains(&v) {
                continue;
            }
            let Some(node) = graph.node(v) else {
                continue;
            };
            if node.is_multiple_choice_option || is_duelist_weapon_mastery(graph, v) {
                continue;
            }
            if let Some(mc_parent) = node.multiple_choice_parent
                && (used_mc_parents.contains(&mc_parent)
                    || (!alloc.contains(&mc_parent) && mc_parent != asc.start_node_id))
            {
                continue;
            }
            if !requirements_met(node, asc, alloc, variants) {
                continue;
            }
            let step_cost = u32::from(!node.is_free);
            if d + step_cost > remaining {
                continue;
            }
            dist.insert(v, d + step_cost);
            parent.insert(v, u);
            if !node.is_notable {
                queue.push_back(v);
            }
        }
    }

    let mut out: Vec<(Vec<u32>, BTreeMap<u32, u32>)> = Vec::new();
    for (&nid, &cost) in &dist {
        if alloc.contains(&nid) || nid == asc.start_node_id || cost > remaining {
            continue;
        }
        let Some(node) = graph.node(nid) else {
            continue;
        };
        if !node.is_notable && !node.is_free {
            continue;
        }

        let mut path = Vec::new();
        let mut cur = nid;
        let mut valid = true;
        while cur != asc.start_node_id && !alloc.contains(&cur) {
            path.push(cur);
            if let Some(&p) = parent.get(&cur) {
                cur = p;
            } else {
                valid = false;
                break;
            }
        }
        if !valid || path.is_empty() {
            continue;
        }
        path.sort_unstable();
        if graph.paid_ascendancy_node_count(path.iter().copied()) > remaining {
            continue;
        }

        let variant_nodes: Vec<&PassiveNode> = path
            .iter()
            .filter_map(|&pid| graph.node(pid))
            .filter(|n| n.is_multiple_choice_variant && !variants.contains_key(&n.skill_id))
            .collect();

        if variant_nodes.is_empty() {
            out.push((path, BTreeMap::new()));
        } else {
            let mut combos: Vec<BTreeMap<u32, u32>> = vec![BTreeMap::new()];
            for vn in variant_nodes {
                let mut effects: Vec<u32> =
                    vn.variant_effects.iter().map(|e| e.effect_id).collect();
                effects.sort_unstable();
                let gating: Vec<u32> = effects
                    .iter()
                    .copied()
                    .filter(|eff| gating_variants.contains(&(vn.skill_id, *eff)))
                    .collect();
                if !gating.is_empty() {
                    effects = gating;
                } else if let Some(&locked) = locked_variants.get(&vn.skill_id)
                    && effects.contains(&locked)
                {
                    effects = vec![locked];
                } else if let Some(&first) = effects.first() {
                    effects = vec![first];
                }
                let mut next = Vec::new();
                for base_map in &combos {
                    for &eff_id in &effects {
                        let mut m = base_map.clone();
                        m.insert(vn.skill_id, eff_id);
                        next.push(m);
                    }
                }
                combos = next;
            }
            for vmap in combos {
                out.push((path.clone(), vmap));
            }
        }
    }

    out.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    out
}
