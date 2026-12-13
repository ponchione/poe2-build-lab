use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::tree::{AscendancyTreeInfo, PassiveGraph, PassiveNode};

use super::ascendancy_point_cost;

pub(super) fn is_duelist_weapon_mastery(graph: &PassiveGraph, nid: u32) -> bool {
    graph.node(nid).is_some_and(|n| {
        n.ascendancy_id.as_deref() == Some("Duelist1") && n.name.starts_with("Weapon Mastery:")
    })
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

#[allow(clippy::too_many_arguments)]
pub(super) fn enumerate_next_ascendancy_branches_impl(
    graph: &PassiveGraph,
    asc: &AscendancyTreeInfo,
    allowed: &BTreeSet<u32>,
    alloc: &BTreeSet<u32>,
    variants: &BTreeMap<u32, u32>,
    remaining: u32,
    core_only: bool,
    gating_variants: Option<&BTreeSet<(u32, u32)>>,
    locked_variants: Option<&BTreeMap<u32, u32>>,
) -> Vec<(Vec<u32>, BTreeMap<u32, u32>)> {
    let mut used_mc_parents: BTreeSet<u32> = BTreeSet::new();
    for &nid in alloc {
        if let Some(node) = graph.node(nid)
            && let Some(parent) = node.multiple_choice_parent
        {
            used_mc_parents.insert(parent);
        }
    }
    let used_masteries: usize = alloc
        .iter()
        .filter(|&&nid| is_duelist_weapon_mastery(graph, nid))
        .count();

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
            if core_only && (node.is_multiple_choice_option || is_duelist_weapon_mastery(graph, v))
            {
                continue;
            }
            if let Some(mc_parent) = node.multiple_choice_parent
                && (used_mc_parents.contains(&mc_parent)
                    || (!alloc.contains(&mc_parent) && mc_parent != asc.start_node_id))
            {
                continue;
            }
            if let Some(vr) = node.variant_requirement
                && (!alloc.contains(&vr.parent_node_id)
                    || variants.get(&vr.parent_node_id).copied() != Some(vr.effect_id))
            {
                continue;
            }
            if !node
                .unlock_constraint_nodes
                .iter()
                .all(|req| *req == asc.start_node_id || alloc.contains(req))
            {
                continue;
            }
            let step_cost = if node.is_free || node.is_multiple_choice_option {
                0
            } else {
                1
            };
            if d + step_cost > remaining {
                continue;
            }
            dist.insert(v, d + step_cost);
            parent.insert(v, u);
            if !node.is_notable
                && !node.is_multiple_choice_option
                && !is_duelist_weapon_mastery(graph, v)
            {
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
        if !node.is_notable && !node.is_multiple_choice_option && !node.is_free {
            continue;
        }
        if core_only && (node.is_multiple_choice_option || is_duelist_weapon_mastery(graph, nid)) {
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
        if ascendancy_point_cost(graph, &path) > remaining {
            continue;
        }

        let added_masteries = path
            .iter()
            .filter(|&&pid| is_duelist_weapon_mastery(graph, pid))
            .count();
        if added_masteries > 0 {
            let mut combined = alloc.clone();
            combined.extend(path.iter().copied());
            let mastery_cap = max_duelist_weapon_masteries(graph, &combined);
            if used_masteries + added_masteries > mastery_cap {
                continue;
            }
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
                if core_only {
                    let gating = gating_variants.map(|gv| {
                        effects
                            .iter()
                            .copied()
                            .filter(|eff| gv.contains(&(vn.skill_id, *eff)))
                            .collect::<Vec<u32>>()
                    });
                    if let Some(g) = gating
                        && !g.is_empty()
                    {
                        effects = g;
                    } else if let Some(&locked) =
                        locked_variants.and_then(|lv| lv.get(&vn.skill_id))
                        && effects.contains(&locked)
                    {
                        effects = vec![locked];
                    } else if let Some(&first) = effects.first() {
                        effects = vec![first];
                    }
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
