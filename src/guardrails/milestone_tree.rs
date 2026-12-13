use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use crate::buildspec::BuildSpec;
use crate::tree::{PassiveGraph, PassiveNode};

/// Select a legal, connected prefix of target ascendancy nodes using BFS from `asc_start`.
pub(crate) fn select_ascendancy_prefix(
    graph: &PassiveGraph,
    target_spec: &BuildSpec,
    class_name: &str,
    asc_id: &str,
    asc_start: u32,
    asc_cap: u32,
) -> (Vec<u32>, BTreeSet<u32>) {
    let Some(asc_info) = graph.ascendancy(asc_id) else {
        return (Vec::new(), BTreeSet::new());
    };

    let mut target_order: HashMap<u32, usize> = HashMap::new();
    let mut candidate_set: BTreeSet<u32> = BTreeSet::new();
    for (idx, &nid) in target_spec.tree.nodes.iter().enumerate() {
        if let Some(node) = graph.node(nid)
            && !node.is_start_node()
            && !node.is_blighted
            && !node.is_unallocatable()
            && graph.node_belongs_to_ascendancy(node, asc_info)
        {
            target_order.entry(nid).or_insert(idx);
            candidate_set.insert(nid);
        }
    }

    let bfs_dist = compute_bfs_distances(graph, &[asc_start], &candidate_set);

    let mut allocated: BTreeSet<u32> = BTreeSet::new();
    allocated.insert(asc_start);
    let mut kept: Vec<u32> = Vec::new();
    let mut asc_used = 0u32;
    let mut chosen_mc_parents: BTreeSet<u32> = BTreeSet::new();
    let mut weapon_masteries = 0usize;
    let mut has_additional_ws = false;

    loop {
        let mut best: Option<(usize, usize, u32)> = None;
        for &nid in &candidate_set {
            if allocated.contains(&nid) {
                continue;
            }
            let Some(&dist) = bfs_dist.get(&nid) else {
                continue;
            };
            if !graph
                .neighbors(nid)
                .iter()
                .any(|nbr| allocated.contains(nbr))
            {
                continue;
            }
            let node = graph.node(nid).expect("candidate exists");
            let cost = if node.is_free || node.is_multiple_choice_option {
                0
            } else {
                1
            };
            if asc_used + cost > asc_cap {
                continue;
            }
            if !constraints_satisfied(node, &allocated, Some(asc_id), &target_spec.tree.variants) {
                continue;
            }
            if node.is_multiple_choice_option {
                let Some(parent) = node.multiple_choice_parent else {
                    continue;
                };
                if !allocated.contains(&parent) || chosen_mc_parents.contains(&parent) {
                    continue;
                }
            }
            if node.is_free
                && node.ascendancy_id.as_deref() == Some("Duelist1")
                && node.name.starts_with("Weapon Mastery:")
            {
                let max_wm = if has_additional_ws { 3 } else { 2 };
                if weapon_masteries >= max_wm {
                    continue;
                }
            }

            let key = (dist, target_order[&nid], nid);
            if best.is_none_or(|b| key < b) {
                best = Some(key);
            }
        }

        let Some((_, _, chosen)) = best else {
            break;
        };

        let node = graph.node(chosen).expect("chosen exists");
        let cost = if node.is_free || node.is_multiple_choice_option {
            0
        } else {
            1
        };
        asc_used += cost;
        if node.is_multiple_choice_option
            && let Some(parent) = node.multiple_choice_parent
        {
            chosen_mc_parents.insert(parent);
        }
        if node.is_free
            && node.ascendancy_id.as_deref() == Some("Duelist1")
            && node.name.starts_with("Weapon Mastery:")
        {
            weapon_masteries += 1;
        }
        if let Some(resolved) = graph.resolve_node(chosen, Some(class_name), Some(asc_id))
            && resolved.grants_additional_weapon_set
        {
            has_additional_ws = true;
        }
        allocated.insert(chosen);
        kept.push(chosen);
    }

    (kept, allocated)
}

/// Select a legal, connected prefix of Weapon Set 0 main-tree nodes, following
/// `target_spec.tree.allocation_order` when present and falling back to BFS from `roots`
/// only when `allocation_order` is empty or after consuming it.
pub(crate) fn select_main_set0_prefix(
    graph: &PassiveGraph,
    target_spec: &BuildSpec,
    roots: &[u32],
    allocated_asc: &BTreeSet<u32>,
    asc_id: Option<&str>,
    set0_cap: u32,
) -> (Vec<u32>, BTreeSet<u32>, u32) {
    let mut target_order: HashMap<u32, usize> = HashMap::new();
    let mut candidate_set: BTreeSet<u32> = BTreeSet::new();
    for (idx, &nid) in target_spec.tree.nodes.iter().enumerate() {
        if let Some(node) = graph.node(nid)
            && !node.is_start_node()
            && !node.is_blighted
            && !node.is_unallocatable()
            && node.ascendancy_id.is_none()
        {
            target_order.entry(nid).or_insert(idx);
            candidate_set.insert(nid);
        }
    }

    let bfs_dist = compute_bfs_distances(graph, roots, &candidate_set);

    let mut allocated: BTreeSet<u32> = roots.iter().copied().collect();
    let mut combined_check: BTreeSet<u32> = allocated.union(allocated_asc).copied().collect();
    let mut kept: Vec<u32> = Vec::new();
    let mut used = 0u32;
    let mut chosen_mc_parents: BTreeSet<u32> = BTreeSet::new();

    let is_allocatable_now = |nid: u32,
                              allocated: &BTreeSet<u32>,
                              combined_check: &BTreeSet<u32>,
                              chosen_mc_parents: &BTreeSet<u32>,
                              used: u32|
     -> Option<u32> {
        if allocated.contains(&nid) {
            return None;
        }
        bfs_dist.get(&nid)?;
        if !graph
            .neighbors(nid)
            .iter()
            .any(|nbr| allocated.contains(nbr))
        {
            return None;
        }
        let node = graph.node(nid)?;
        let cost = if node.is_free { 0 } else { 1 };
        if used + cost > set0_cap {
            return None;
        }
        if !constraints_satisfied(node, combined_check, asc_id, &target_spec.tree.variants) {
            return None;
        }
        if node.is_multiple_choice_option {
            let parent = node.multiple_choice_parent?;
            if !allocated.contains(&parent) || chosen_mc_parents.contains(&parent) {
                return None;
            }
        }
        Some(cost)
    };

    if !target_spec.tree.allocation_order.is_empty() {
        let mut seen_order = BTreeSet::new();
        let mut remaining_order: Vec<u32> = target_spec
            .tree
            .allocation_order
            .iter()
            .copied()
            .filter(|nid| candidate_set.contains(nid) && seen_order.insert(*nid))
            .collect();

        while !remaining_order.is_empty() {
            let mut picked: Option<(usize, u32, u32)> = None;
            for (pos, &nid) in remaining_order.iter().enumerate() {
                if let Some(cost) =
                    is_allocatable_now(nid, &allocated, &combined_check, &chosen_mc_parents, used)
                {
                    picked = Some((pos, nid, cost));
                    break;
                }
            }
            let Some((pos, chosen, cost)) = picked else {
                break;
            };
            remaining_order.remove(pos);
            used += cost;
            let node = graph.node(chosen).expect("chosen exists");
            if node.is_multiple_choice_option
                && let Some(parent) = node.multiple_choice_parent
            {
                chosen_mc_parents.insert(parent);
            }
            allocated.insert(chosen);
            combined_check.insert(chosen);
            kept.push(chosen);
        }
    }

    loop {
        let mut best: Option<(usize, usize, u32)> = None;
        for &nid in &candidate_set {
            let Some(&dist) = bfs_dist.get(&nid) else {
                continue;
            };
            if is_allocatable_now(nid, &allocated, &combined_check, &chosen_mc_parents, used)
                .is_none()
            {
                continue;
            }

            let key = (dist, target_order[&nid], nid);
            if best.is_none_or(|b| key < b) {
                best = Some(key);
            }
        }

        let Some((_, _, chosen)) = best else {
            break;
        };

        let node = graph.node(chosen).expect("chosen exists");
        if !node.is_free {
            used += 1;
        }
        if node.is_multiple_choice_option
            && let Some(parent) = node.multiple_choice_parent
        {
            chosen_mc_parents.insert(parent);
        }
        allocated.insert(chosen);
        combined_check.insert(chosen);
        kept.push(chosen);
    }

    (kept, allocated, used)
}

/// Select a legal, connected prefix of Weapon Set *i* (`1..=3`) nodes anchored to `allocated_set0`.
pub(crate) fn select_weapon_set_prefix(
    graph: &PassiveGraph,
    target_spec: &BuildSpec,
    target_ws_nodes: &[u32],
    allocated_set0: &BTreeSet<u32>,
    allocated_asc: &BTreeSet<u32>,
    asc_id: Option<&str>,
    max_ws_points: u32,
) -> Vec<u32> {
    if max_ws_points == 0 || target_ws_nodes.is_empty() {
        return Vec::new();
    }

    let mut target_order: HashMap<u32, usize> = HashMap::new();
    let mut candidate_set: BTreeSet<u32> = BTreeSet::new();
    for (idx, &nid) in target_ws_nodes.iter().enumerate() {
        if allocated_set0.contains(&nid) {
            continue;
        }
        if let Some(node) = graph.node(nid)
            && !node.is_global_only()
            && !node.is_blighted
            && !node.is_unallocatable()
        {
            target_order.entry(nid).or_insert(idx);
            candidate_set.insert(nid);
        }
    }

    let seeds: Vec<u32> = allocated_set0.iter().copied().collect();
    let bfs_dist = compute_bfs_distances(graph, &seeds, &candidate_set);

    let mut allocated_ws: BTreeSet<u32> = allocated_set0.clone();
    let mut combined_check: BTreeSet<u32> = allocated_set0.union(allocated_asc).copied().collect();
    let mut kept: Vec<u32> = Vec::new();
    let mut used = 0u32;

    loop {
        let mut best: Option<(usize, usize, u32)> = None;
        for &nid in &candidate_set {
            if allocated_ws.contains(&nid) {
                continue;
            }
            let Some(&dist) = bfs_dist.get(&nid) else {
                continue;
            };
            if !graph
                .neighbors(nid)
                .iter()
                .any(|nbr| allocated_ws.contains(nbr))
            {
                continue;
            }
            let node = graph.node(nid).expect("candidate exists");
            let cost = if node.is_free { 0 } else { 1 };
            if used + cost > max_ws_points {
                continue;
            }
            if !constraints_satisfied(node, &combined_check, asc_id, &target_spec.tree.variants) {
                continue;
            }

            let key = (dist, target_order[&nid], nid);
            if best.is_none_or(|b| key < b) {
                best = Some(key);
            }
        }

        let Some((_, _, chosen)) = best else {
            break;
        };

        let node = graph.node(chosen).expect("chosen exists");
        if !node.is_free {
            used += 1;
        }
        allocated_ws.insert(chosen);
        combined_check.insert(chosen);
        kept.push(chosen);
    }

    kept
}

fn constraints_satisfied(
    node: &PassiveNode,
    allocated: &BTreeSet<u32>,
    active_asc_id: Option<&str>,
    variants: &BTreeMap<u32, u32>,
) -> bool {
    if let Some(ref req_asc) = node.unlock_constraint_ascendancy
        && active_asc_id != Some(req_asc.as_str())
    {
        return false;
    }
    for &req_node in &node.unlock_constraint_nodes {
        if !allocated.contains(&req_node) {
            return false;
        }
    }
    if let Some(vreq) = node.variant_requirement
        && (!allocated.contains(&vreq.parent_node_id)
            || variants.get(&vreq.parent_node_id) != Some(&vreq.effect_id))
    {
        return false;
    }
    true
}

fn compute_bfs_distances(
    graph: &PassiveGraph,
    seeds: &[u32],
    allowed: &BTreeSet<u32>,
) -> HashMap<u32, usize> {
    let mut dist: HashMap<u32, usize> = HashMap::new();
    let mut queue: VecDeque<(u32, usize)> = VecDeque::new();
    for &seed in seeds {
        if dist.insert(seed, 0).is_none() {
            queue.push_back((seed, 0));
        }
    }
    while let Some((cur, d)) = queue.pop_front() {
        for &nbr in graph.neighbors(cur) {
            if allowed.contains(&nbr) && !dist.contains_key(&nbr) {
                dist.insert(nbr, d + 1);
                queue.push_back((nbr, d + 1));
            }
        }
    }
    dist
}
