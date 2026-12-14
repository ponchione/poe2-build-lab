use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use crate::buildspec::BuildSpec;
use crate::tree::{PassiveGraph, PassiveNode};

#[derive(Clone, Copy)]
enum PrefixMode<'a> {
    Ascendancy {
        asc: (&'a str, &'a str),
        cap: u32,
    },
    MainSet0 {
        asc: Option<(&'a str, &'a str)>,
        cap: u32,
    },
    WeaponSet {
        asc: Option<(&'a str, &'a str)>,
        cap: u32,
    },
}

struct PrefixWalker<'a> {
    graph: &'a PassiveGraph,
    variants: &'a BTreeMap<u32, u32>,
    mode: PrefixMode<'a>,
    bfs_dist: HashMap<u32, usize>,
    allocated: BTreeSet<u32>,
    combined_check: BTreeSet<u32>,
    chosen_mc_parents: BTreeSet<u32>,
    kept: Vec<u32>,
    used: u32,
}

impl<'a> PrefixWalker<'a> {
    fn new(
        graph: &'a PassiveGraph,
        target_spec: &'a BuildSpec,
        seeds: &[u32],
        extra_check: Option<&BTreeSet<u32>>,
        candidate_set: &BTreeSet<u32>,
        mode: PrefixMode<'a>,
    ) -> Self {
        let allocated: BTreeSet<u32> = seeds.iter().copied().collect();
        let mut combined_check = allocated.clone();
        if let Some(extra) = extra_check {
            combined_check.extend(extra.iter().copied());
        }
        Self {
            graph,
            variants: &target_spec.tree.variants,
            mode,
            bfs_dist: compute_bfs_distances(graph, seeds, candidate_set),
            allocated,
            combined_check,
            chosen_mc_parents: BTreeSet::new(),
            kept: Vec::new(),
            used: 0,
        }
    }

    fn can_allocate(&self, nid: u32, extra_ok: impl FnOnce(&PassiveNode) -> bool) -> Option<u32> {
        if self.allocated.contains(&nid) || !self.bfs_dist.contains_key(&nid) {
            return None;
        }
        if !self
            .graph
            .neighbors(nid)
            .iter()
            .any(|n| self.allocated.contains(n))
        {
            return None;
        }
        let node = self.graph.node(nid)?;
        let (asc_ids, cap, free_mc, enforce_mc) = match self.mode {
            PrefixMode::Ascendancy { asc, cap } => (Some(asc), cap, true, true),
            PrefixMode::MainSet0 { asc, cap } => (asc, cap, false, true),
            PrefixMode::WeaponSet { asc, cap } => (asc, cap, false, false),
        };
        let cost = u32::from(!node.is_free && !(free_mc && node.is_multiple_choice_option));
        if self.used + cost > cap
            || !constraints_satisfied(node, &self.combined_check, asc_ids, self.variants)
        {
            return None;
        }
        if enforce_mc && node.is_multiple_choice_option {
            let parent = node.multiple_choice_parent?;
            if !self.allocated.contains(&parent) || self.chosen_mc_parents.contains(&parent) {
                return None;
            }
        }
        extra_ok(node).then_some(cost)
    }

    fn commit(&mut self, nid: u32, cost: u32, on_commit: impl FnOnce(u32, &PassiveNode)) {
        self.used += cost;
        let node = self.graph.node(nid).expect("chosen exists");
        if !matches!(self.mode, PrefixMode::WeaponSet { .. })
            && node.is_multiple_choice_option
            && let Some(parent) = node.multiple_choice_parent
        {
            self.chosen_mc_parents.insert(parent);
        }
        on_commit(nid, node);
        self.allocated.insert(nid);
        self.combined_check.insert(nid);
        self.kept.push(nid);
    }

    fn run_greedy_bfs<S>(
        &mut self,
        candidate_set: &BTreeSet<u32>,
        target_order: &HashMap<u32, usize>,
        state: &mut S,
        mut extra_ok: impl FnMut(&PassiveNode, &S) -> bool,
        mut on_commit: impl FnMut(u32, &PassiveNode, &mut S),
    ) {
        let mut frontier: BTreeSet<u32> = BTreeSet::new();
        for &alloc_id in &self.allocated {
            for &nbr in self.graph.neighbors(alloc_id) {
                if candidate_set.contains(&nbr)
                    && !self.allocated.contains(&nbr)
                    && self.bfs_dist.contains_key(&nbr)
                {
                    frontier.insert(nbr);
                }
            }
        }
        loop {
            let mut best: Option<(usize, usize, u32, u32)> = None;
            for &nid in &frontier {
                let Some(&dist) = self.bfs_dist.get(&nid) else {
                    continue;
                };
                let Some(cost) = self.can_allocate(nid, |node| extra_ok(node, state)) else {
                    continue;
                };
                let key = (dist, target_order[&nid], nid);
                if best.is_none_or(|(bd, bo, bn, _)| key < (bd, bo, bn)) {
                    best = Some((key.0, key.1, key.2, cost));
                }
            }
            let Some((_, _, chosen, cost)) = best else {
                break;
            };
            frontier.remove(&chosen);
            self.commit(chosen, cost, |id, node| on_commit(id, node, state));
            for &nbr in self.graph.neighbors(chosen) {
                if candidate_set.contains(&nbr)
                    && !self.allocated.contains(&nbr)
                    && self.bfs_dist.contains_key(&nbr)
                {
                    frontier.insert(nbr);
                }
            }
        }
    }
}

fn collect_candidates(
    graph: &PassiveGraph,
    nodes: &[u32],
    mut filter: impl FnMut(u32, &PassiveNode) -> bool,
) -> (HashMap<u32, usize>, BTreeSet<u32>) {
    let mut target_order: HashMap<u32, usize> = HashMap::new();
    let mut candidate_set: BTreeSet<u32> = BTreeSet::new();
    for (idx, &nid) in nodes.iter().enumerate() {
        if let Some(node) = graph.node(nid)
            && !node.is_blighted
            && !node.is_unallocatable()
            && filter(nid, node)
        {
            target_order.entry(nid).or_insert(idx);
            candidate_set.insert(nid);
        }
    }
    (target_order, candidate_set)
}

fn is_duelist_weapon_mastery(node: &PassiveNode) -> bool {
    node.is_free
        && node.ascendancy_id.as_deref() == Some("Duelist1")
        && node.name.starts_with("Weapon Mastery:")
}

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
    let (target_order, candidate_set) =
        collect_candidates(graph, &target_spec.tree.nodes, |_, node| {
            !node.is_start_node() && graph.node_belongs_to_ascendancy(node, asc_info)
        });
    let mut walker = PrefixWalker::new(
        graph,
        target_spec,
        &[asc_start],
        None,
        &candidate_set,
        PrefixMode::Ascendancy {
            asc: (asc_info.id.as_str(), asc_info.base_ascendancy_id.as_str()),
            cap: asc_cap,
        },
    );
    let mut asc_state = (0usize, false);
    walker.run_greedy_bfs(
        &candidate_set,
        &target_order,
        &mut asc_state,
        |node, &(wm, extra_ws)| {
            !is_duelist_weapon_mastery(node) || wm < if extra_ws { 3 } else { 2 }
        },
        |chosen, node, (wm, extra_ws)| {
            if is_duelist_weapon_mastery(node) {
                *wm += 1;
            }
            if graph
                .resolve_node(chosen, Some(class_name), Some(asc_id))
                .is_some_and(|r| r.grants_additional_weapon_set)
            {
                *extra_ws = true;
            }
        },
    );
    (walker.kept, walker.allocated)
}

/// Select a legal, connected prefix of Weapon Set 0 main-tree nodes, following
/// `target_spec.tree.allocation_order` when present and falling back to BFS from `roots`
/// only when `allocation_order` is empty or after consuming it.
pub(crate) fn select_main_set0_prefix(
    graph: &PassiveGraph,
    target_spec: &BuildSpec,
    roots: &[u32],
    allocated_asc: &BTreeSet<u32>,
    asc: Option<(&str, &str)>,
    set0_cap: u32,
) -> (Vec<u32>, BTreeSet<u32>, u32) {
    let (target_order, candidate_set) =
        collect_candidates(graph, &target_spec.tree.nodes, |_, node| {
            !node.is_start_node() && node.ascendancy_id.is_none()
        });
    let mut walker = PrefixWalker::new(
        graph,
        target_spec,
        roots,
        Some(allocated_asc),
        &candidate_set,
        PrefixMode::MainSet0 { asc, cap: set0_cap },
    );
    if !target_spec.tree.allocation_order.is_empty() {
        let mut seen = BTreeSet::new();
        let mut remaining: Vec<u32> = target_spec
            .tree
            .allocation_order
            .iter()
            .copied()
            .filter(|nid| candidate_set.contains(nid) && seen.insert(*nid))
            .collect();
        while let Some((pos, chosen, cost)) = remaining
            .iter()
            .enumerate()
            .find_map(|(pos, &nid)| walker.can_allocate(nid, |_| true).map(|c| (pos, nid, c)))
        {
            remaining.remove(pos);
            walker.commit(chosen, cost, |_, _| {});
        }
    }
    walker.run_greedy_bfs(
        &candidate_set,
        &target_order,
        &mut (),
        |_, _| true,
        |_, _, _| {},
    );
    (walker.kept, walker.allocated, walker.used)
}

/// Select a legal, connected prefix of Weapon Set *i* (`1..=3`) nodes anchored to `allocated_set0`.
pub(crate) fn select_weapon_set_prefix(
    graph: &PassiveGraph,
    target_spec: &BuildSpec,
    target_ws_nodes: &[u32],
    allocated_set0: &BTreeSet<u32>,
    allocated_asc: &BTreeSet<u32>,
    asc: Option<(&str, &str)>,
    max_ws_points: u32,
) -> Vec<u32> {
    if max_ws_points == 0 || target_ws_nodes.is_empty() {
        return Vec::new();
    }
    let (target_order, candidate_set) = collect_candidates(graph, target_ws_nodes, |nid, node| {
        !allocated_set0.contains(&nid) && !node.is_global_only()
    });
    let seeds: Vec<u32> = allocated_set0.iter().copied().collect();
    let mut walker = PrefixWalker::new(
        graph,
        target_spec,
        &seeds,
        Some(allocated_asc),
        &candidate_set,
        PrefixMode::WeaponSet {
            asc,
            cap: max_ws_points,
        },
    );
    walker.run_greedy_bfs(
        &candidate_set,
        &target_order,
        &mut (),
        |_, _| true,
        |_, _, _| {},
    );
    walker.kept
}

fn constraints_satisfied(
    node: &PassiveNode,
    allocated: &BTreeSet<u32>,
    active_asc: Option<(&str, &str)>,
    variants: &BTreeMap<u32, u32>,
) -> bool {
    if let Some(ref req_asc) = node.unlock_constraint_ascendancy
        && active_asc.is_none_or(|(id, base)| id != req_asc.as_str() && base != req_asc.as_str())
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
