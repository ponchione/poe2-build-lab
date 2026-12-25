use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use crate::buildspec::BuildSpec;
use crate::tree::{AscendancyTreeInfo, PassiveGraph, PassiveNode};

/// The point pool a prefix spends from, up to `cap` points, under the build's ascendancy.
#[derive(Clone, Copy)]
struct PrefixPool<'a> {
    kind: PoolKind,
    asc: Option<&'a AscendancyTreeInfo>,
    cap: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PoolKind {
    Ascendancy,
    MainSet0,
    WeaponSet,
}

struct PrefixWalker<'a> {
    graph: &'a PassiveGraph,
    variants: &'a BTreeMap<u32, u32>,
    pool: PrefixPool<'a>,
    /// Candidate node -> its position in the target build's node list.
    target_order: HashMap<u32, usize>,
    bfs_dist: HashMap<u32, usize>,
    allocated: BTreeSet<u32>,
    combined_check: BTreeSet<u32>,
    chosen_mc_parents: BTreeSet<u32>,
    weapon_masteries: usize,
    max_weapon_masteries: usize,
    kept: Vec<u32>,
    used: u32,
}

impl<'a> PrefixWalker<'a> {
    /// `allocated` seeds the walk; constraints may also be met by `extra_check` nodes.
    fn new(
        graph: &'a PassiveGraph,
        target_spec: &'a BuildSpec,
        allocated: BTreeSet<u32>,
        extra_check: &BTreeSet<u32>,
        target_order: HashMap<u32, usize>,
        pool: PrefixPool<'a>,
    ) -> Self {
        Self {
            graph,
            variants: &target_spec.tree.variants,
            pool,
            bfs_dist: compute_bfs_distances(graph, &allocated, &target_order),
            target_order,
            combined_check: allocated.union(extra_check).copied().collect(),
            allocated,
            chosen_mc_parents: BTreeSet::new(),
            weapon_masteries: 0,
            max_weapon_masteries: 2,
            kept: Vec::new(),
            used: 0,
        }
    }

    /// The point cost of allocating `nid` next, or `None` when it cannot be allocated now.
    fn allocation_cost(&self, nid: u32) -> Option<u32> {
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
        let free_option = self.pool.kind == PoolKind::Ascendancy && node.is_multiple_choice_option;
        let cost = u32::from(!node.is_free && !free_option);
        let is_met = |id: u32| self.combined_check.contains(&id);
        if self.used + cost > self.pool.cap
            || !node.ascendancy_constraint_met(self.pool.asc)
            || !node.unlock_constraint_nodes.iter().copied().all(is_met)
            || !node.variant_constraint_met(self.variants, is_met)
        {
            return None;
        }
        if self.pool.kind != PoolKind::WeaponSet && node.is_multiple_choice_option {
            let parent = node.multiple_choice_parent?;
            if !self.allocated.contains(&parent) || self.chosen_mc_parents.contains(&parent) {
                return None;
            }
        }
        (!node.is_duelist_weapon_mastery() || self.weapon_masteries < self.max_weapon_masteries)
            .then_some(cost)
    }

    fn commit(&mut self, nid: u32, cost: u32) {
        self.used += cost;
        let node = self.graph.node(nid).expect("chosen exists");
        if node.is_multiple_choice_option {
            self.chosen_mc_parents.extend(node.multiple_choice_parent);
        }
        self.weapon_masteries += usize::from(node.is_duelist_weapon_mastery());
        if self.pool.asc.is_some_and(|asc| {
            self.graph
                .resolve_node_ref(nid, Some(&asc.class_name), Some(&asc.id))
                .is_some_and(|n| n.grants_additional_weapon_set)
        }) {
            self.max_weapon_masteries = 3;
        }
        self.allocated.insert(nid);
        self.combined_check.insert(nid);
        self.kept.push(nid);
    }

    fn consume_in_order(&mut self, mut remaining: Vec<u32>) {
        while let Some((pos, cost)) = remaining
            .iter()
            .enumerate()
            .find_map(|(pos, &nid)| Some((pos, self.allocation_cost(nid)?)))
        {
            let chosen = remaining.remove(pos);
            self.commit(chosen, cost);
        }
    }

    /// Orders candidates by completing the path to each notable, nearest first and then by
    /// `target_order`, before any node that leads to no notable.
    fn notable_first_order(&self) -> Vec<u32> {
        let rank = |nid: u32| {
            Some((
                *self.bfs_dist.get(&nid)?,
                *self.target_order.get(&nid)?,
                nid,
            ))
        };
        let mut ranked: Vec<(usize, usize, u32)> = self
            .target_order
            .keys()
            .filter_map(|&nid| rank(nid))
            .collect();
        ranked.sort_unstable();
        let mut order: Vec<u32> = Vec::with_capacity(ranked.len());
        for &(_, _, notable) in ranked
            .iter()
            .filter(|&&(_, _, nid)| self.graph.node(nid).is_some_and(|n| n.is_notable))
        {
            let mut path = vec![notable];
            let mut cur = notable;
            while let Some((_, _, prev)) = self
                .graph
                .neighbors(cur)
                .iter()
                .filter_map(|&nbr| rank(nbr))
                .filter(|&(dist, _, _)| dist + 1 == self.bfs_dist[&cur])
                .min()
            {
                path.push(prev);
                cur = prev;
            }
            order.extend(path.into_iter().rev());
        }
        order.extend(ranked.iter().map(|&(_, _, nid)| nid));
        let mut seen = BTreeSet::new();
        order.retain(|&nid| seen.insert(nid));
        order
    }

    /// Reachable, unallocated neighbors of `nid`.
    fn open_neighbors(&self, nid: u32) -> impl Iterator<Item = u32> {
        self.graph
            .neighbors(nid)
            .iter()
            .copied()
            .filter(|nbr| !self.allocated.contains(nbr) && self.bfs_dist.contains_key(nbr))
    }

    fn run_greedy_bfs(&mut self) {
        let mut frontier: BTreeSet<u32> = self
            .allocated
            .iter()
            .flat_map(|&nid| self.open_neighbors(nid))
            .collect();
        while let Some((_, _, chosen, cost)) = frontier
            .iter()
            .filter_map(|&nid| {
                let cost = self.allocation_cost(nid)?;
                Some((self.bfs_dist[&nid], self.target_order[&nid], nid, cost))
            })
            .min()
        {
            frontier.remove(&chosen);
            self.commit(chosen, cost);
            frontier.extend(self.open_neighbors(chosen));
        }
    }
}

fn collect_candidates(
    graph: &PassiveGraph,
    nodes: &[u32],
    filter: impl Fn(u32, &PassiveNode) -> bool,
) -> HashMap<u32, usize> {
    let mut target_order: HashMap<u32, usize> = HashMap::new();
    for (idx, &nid) in nodes.iter().enumerate() {
        if let Some(node) = graph.node(nid)
            && !node.is_blighted
            && !node.is_unallocatable()
            && filter(nid, node)
        {
            target_order.entry(nid).or_insert(idx);
        }
    }
    target_order
}

/// Select a legal, connected prefix of `asc`'s target nodes from its start, finishing the path to
/// one notable before starting the next.
pub(crate) fn select_ascendancy_prefix(
    graph: &PassiveGraph,
    target_spec: &BuildSpec,
    asc: &AscendancyTreeInfo,
    asc_cap: u32,
) -> (Vec<u32>, BTreeSet<u32>) {
    let mut walker = PrefixWalker::new(
        graph,
        target_spec,
        BTreeSet::from([asc.start_node_id]),
        &BTreeSet::new(),
        collect_candidates(graph, &target_spec.tree.nodes, |_, node| {
            !node.is_start_node() && graph.node_belongs_to_ascendancy(node, asc)
        }),
        PrefixPool {
            kind: PoolKind::Ascendancy,
            asc: Some(asc),
            cap: asc_cap,
        },
    );
    walker.consume_in_order(walker.notable_first_order());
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
    asc: Option<&AscendancyTreeInfo>,
    set0_cap: u32,
) -> (Vec<u32>, BTreeSet<u32>, u32) {
    let mut walker = PrefixWalker::new(
        graph,
        target_spec,
        roots.iter().copied().collect(),
        allocated_asc,
        collect_candidates(graph, &target_spec.tree.nodes, |_, node| {
            !node.is_start_node() && node.ascendancy_id.is_none()
        }),
        PrefixPool {
            kind: PoolKind::MainSet0,
            asc,
            cap: set0_cap,
        },
    );
    let mut seen = BTreeSet::new();
    let ordered = target_spec.tree.allocation_order.iter().copied();
    walker.consume_in_order(
        ordered
            .filter(|nid| walker.target_order.contains_key(nid) && seen.insert(*nid))
            .collect(),
    );
    walker.run_greedy_bfs();
    (walker.kept, walker.allocated, walker.used)
}

/// Select a legal, connected prefix of Weapon Set *i* (`1..=3`) nodes anchored to `allocated_set0`.
pub(crate) fn select_weapon_set_prefix(
    graph: &PassiveGraph,
    target_spec: &BuildSpec,
    target_ws_nodes: &[u32],
    allocated_set0: &BTreeSet<u32>,
    allocated_asc: &BTreeSet<u32>,
    asc: Option<&AscendancyTreeInfo>,
    max_ws_points: u32,
) -> Vec<u32> {
    if max_ws_points == 0 || target_ws_nodes.is_empty() {
        return Vec::new();
    }
    let mut walker = PrefixWalker::new(
        graph,
        target_spec,
        allocated_set0.clone(),
        allocated_asc,
        collect_candidates(graph, target_ws_nodes, |nid, node| {
            !allocated_set0.contains(&nid) && !node.is_global_only()
        }),
        PrefixPool {
            kind: PoolKind::WeaponSet,
            asc,
            cap: max_ws_points,
        },
    );
    walker.run_greedy_bfs();
    walker.kept
}

fn compute_bfs_distances(
    graph: &PassiveGraph,
    seeds: &BTreeSet<u32>,
    allowed: &HashMap<u32, usize>,
) -> HashMap<u32, usize> {
    let mut dist: HashMap<u32, usize> = seeds.iter().map(|&seed| (seed, 0)).collect();
    let mut queue: VecDeque<(u32, usize)> = seeds.iter().map(|&seed| (seed, 0)).collect();
    while let Some((cur, d)) = queue.pop_front() {
        for &nbr in graph.neighbors(cur) {
            if allowed.contains_key(&nbr) && !dist.contains_key(&nbr) {
                dist.insert(nbr, d + 1);
                queue.push_back((nbr, d + 1));
            }
        }
    }
    dist
}
