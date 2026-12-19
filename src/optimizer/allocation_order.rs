use std::cmp::Reverse;
use std::collections::{BTreeSet, BinaryHeap, HashMap};

use crate::buildspec::BuildSpec;
use crate::tree::{EngineTreeGrants, PassiveGraph, PassiveNode};

const PURE_ATTR_NOTABLE_PENALTY: u32 = 4;
const JEWEL_SOCKET_LEVELING_PENALTY: u32 = 6;
const KEYSTONE_LEVELING_PENALTY: u32 = 8;

/// Builds a connected, leveling-sensible Set-0 main-tree allocation order from class start.
///
/// Preserves valid pre-existing prefixes from `existing_order` within `pinned_initial`, then
/// orders any remaining `pinned_initial` nodes and newly added nodes by completing nearby
/// combat/defense notable clusters early rather than front-loading bare attribute highways or
/// interleaving unrelated branches via raw BFS.
pub(crate) fn build_leveling_allocation_order(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    grants: &EngineTreeGrants,
    pinned_initial: &BTreeSet<u32>,
    existing_order: &[u32],
    preferred_hints: &[u32],
) -> Vec<u32> {
    let ws_non_zero: BTreeSet<u32> = [
        &spec.tree.weapon_set_1,
        &spec.tree.weapon_set_2,
        &spec.tree.weapon_set_3,
    ]
    .into_iter()
    .flatten()
    .copied()
    .collect();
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
    if set0_main.is_empty() {
        return Vec::new();
    }

    let mut main_roots: BTreeSet<u32> = graph
        .class(&spec.character.class)
        .map(|c| c.start_node_id)
        .into_iter()
        .collect();
    main_roots.extend(
        grants
            .alternate_class_start_nodes
            .iter()
            .copied()
            .filter(|&alt| graph.node(alt).is_some_and(PassiveNode::is_class_start)),
    );

    let allocated_asc: BTreeSet<u32> = spec
        .tree
        .nodes
        .iter()
        .copied()
        .filter(|&nid| graph.node(nid).is_some_and(|n| n.ascendancy_id.is_some()))
        .collect();

    let cls_opt =
        (!spec.character.class.trim().is_empty()).then_some(spec.character.class.as_str());
    let asc_opt = (!spec.character.ascendancy.trim().is_empty())
        .then(|| {
            graph
                .ascendancy(&spec.character.ascendancy)
                .map(|a| a.id.as_str())
        })
        .flatten();

    let mut preferred_rank: HashMap<u32, usize> = HashMap::with_capacity(set0_main.len());
    for &id in existing_order.iter().chain(preferred_hints.iter()) {
        if set0_main.contains(&id) {
            let next = preferred_rank.len();
            preferred_rank.entry(id).or_insert(next);
        }
    }

    let ctx = OrderContext {
        graph,
        spec,
        set0_main: &set0_main,
        allocated_asc: &allocated_asc,
        cls_opt,
        asc_opt,
        preferred_rank: &preferred_rank,
    };

    let mut state = OrderState {
        frontier: main_roots,
        ordered: Vec::with_capacity(set0_main.len()),
        last_step_nodes: BTreeSet::new(),
        last_added: None,
    };

    let kept_initial: BTreeSet<u32> = pinned_initial.intersection(&set0_main).copied().collect();
    if !existing_order.is_empty() && !kept_initial.is_empty() {
        consume_existing_prefix(&ctx, &mut state, existing_order, &kept_initial);
    }
    let remaining_initial: BTreeSet<u32> =
        kept_initial.difference(&state.frontier).copied().collect();
    if !remaining_initial.is_empty() {
        schedule_cluster_progression(&ctx, &mut state, &remaining_initial, &kept_initial);
    }
    let remaining_all: BTreeSet<u32> = set0_main.difference(&state.frontier).copied().collect();
    if !remaining_all.is_empty() {
        schedule_cluster_progression(&ctx, &mut state, &remaining_all, &set0_main);
    }
    if state.ordered.len() < set0_main.len() {
        let mut leftovers: Vec<u32> = set0_main.difference(&state.frontier).copied().collect();
        leftovers.sort_by_key(|id| (preferred_rank.get(id).copied().unwrap_or(usize::MAX), *id));
        for nid in leftovers {
            state.frontier.insert(nid);
            state.ordered.push(nid);
        }
    }

    state.ordered
}

struct OrderContext<'a> {
    graph: &'a PassiveGraph,
    spec: &'a BuildSpec,
    set0_main: &'a BTreeSet<u32>,
    allocated_asc: &'a BTreeSet<u32>,
    cls_opt: Option<&'a str>,
    asc_opt: Option<&'a str>,
    preferred_rank: &'a HashMap<u32, usize>,
}

struct OrderState {
    frontier: BTreeSet<u32>,
    ordered: Vec<u32>,
    last_step_nodes: BTreeSet<u32>,
    last_added: Option<u32>,
}

impl OrderState {
    fn commit_path(&mut self, path: &[u32]) {
        self.last_step_nodes.clear();
        for &nid in path {
            if self.frontier.insert(nid) {
                self.ordered.push(nid);
                self.last_step_nodes.insert(nid);
                self.last_added = Some(nid);
            }
        }
    }
}

fn prereqs_satisfied(ctx: &OrderContext<'_>, nid: u32, allocated: &BTreeSet<u32>) -> bool {
    let Some(node) = ctx.graph.node(nid) else {
        return false;
    };
    let present = |req: u32| allocated.contains(&req) || ctx.allocated_asc.contains(&req);
    for &req in &node.unlock_constraint_nodes {
        if ctx.set0_main.contains(&req) && !present(req) {
            return false;
        }
    }
    if let Some(vreq) = node.variant_requirement
        && ctx.set0_main.contains(&vreq.parent_node_id)
        && !present(vreq.parent_node_id)
    {
        return false;
    }
    if node.is_multiple_choice_option
        && let Some(parent) = node.multiple_choice_parent
        && ctx.set0_main.contains(&parent)
        && !present(parent)
    {
        return false;
    }
    true
}

fn consume_existing_prefix(
    ctx: &OrderContext<'_>,
    state: &mut OrderState,
    existing_order: &[u32],
    allowed: &BTreeSet<u32>,
) {
    let mut seen = BTreeSet::new();
    let mut remaining: Vec<u32> = existing_order
        .iter()
        .copied()
        .filter(|id| allowed.contains(id) && !state.frontier.contains(id) && seen.insert(*id))
        .collect();

    let mut committed = Vec::new();
    while let Some(pos) = remaining.iter().position(|&nid| {
        ctx.graph
            .neighbors(nid)
            .iter()
            .any(|nbr| state.frontier.contains(nbr))
            && prereqs_satisfied(ctx, nid, &state.frontier)
    }) {
        let nid = remaining.remove(pos);
        state.frontier.insert(nid);
        state.ordered.push(nid);
        committed.push(nid);
    }
    if let Some(&last) = committed.last() {
        state.last_added = Some(last);
        state.last_step_nodes.clear();
        state.last_step_nodes.insert(last);
    }
}

fn is_pure_attribute_stat_line(line: &str) -> bool {
    let trimmed = line.trim();
    let Some(rest) = trimmed.strip_prefix('+') else {
        return false;
    };
    let mut digits = 0usize;
    for b in rest.bytes() {
        if b.is_ascii_digit() {
            digits += 1;
        } else {
            break;
        }
    }
    if digits == 0 {
        return false;
    }
    let suffix = rest[digits..].trim().to_ascii_lowercase();
    matches!(
        suffix.as_str(),
        "to strength"
            | "to dexterity"
            | "to intelligence"
            | "to all attributes"
            | "to strength and dexterity"
            | "to strength and intelligence"
            | "to dexterity and intelligence"
    )
}

fn landmark_penalty(ctx: &OrderContext<'_>, nid: u32) -> Option<u32> {
    let node = ctx.graph.resolve_node_ref(nid, ctx.cls_opt, ctx.asc_opt)?;
    if node.is_keystone {
        return Some(KEYSTONE_LEVELING_PENALTY);
    }
    if node.is_jewel_socket {
        return ctx
            .spec
            .tree
            .jewels
            .contains_key(&nid)
            .then_some(JEWEL_SOCKET_LEVELING_PENALTY);
    }
    if node.is_notable {
        let pure_attr = !node.clean_stats.is_empty()
            && node
                .clean_stats
                .iter()
                .all(|line| is_pure_attribute_stat_line(line));
        return Some(if pure_attr {
            PURE_ATTR_NOTABLE_PENALTY
        } else {
            0
        });
    }
    None
}

struct FrontierPaths {
    dist: HashMap<u32, (u32, u32)>,
    parent: HashMap<u32, u32>,
    anchor: HashMap<u32, u32>,
}

fn compute_paths_from_frontier(
    ctx: &OrderContext<'_>,
    frontier: &BTreeSet<u32>,
    traversable: &BTreeSet<u32>,
) -> FrontierPaths {
    let mut dist: HashMap<u32, (u32, u32)> = HashMap::new();
    let mut parent: HashMap<u32, u32> = HashMap::new();
    let mut anchor: HashMap<u32, u32> = HashMap::new();
    let mut heap: BinaryHeap<Reverse<(u32, u32, u32)>> = BinaryHeap::new();

    for &root in frontier {
        for &nbr in ctx.graph.neighbors(root) {
            if frontier.contains(&nbr)
                || !traversable.contains(&nbr)
                || !prereqs_satisfied(ctx, nbr, frontier)
            {
                continue;
            }
            let attr_inc = u32::from(ctx.graph.node(nbr).is_some_and(|n| n.is_generic_attribute));
            let cost = (1, attr_inc);
            let better = dist
                .get(&nbr)
                .is_none_or(|&prev| (cost, root) < (prev, anchor[&nbr]));
            if better {
                dist.insert(nbr, cost);
                parent.insert(nbr, root);
                anchor.insert(nbr, root);
                heap.push(Reverse((cost.0, cost.1, nbr)));
            }
        }
    }

    while let Some(Reverse((steps, attrs, cur))) = heap.pop() {
        if dist.get(&cur).copied() != Some((steps, attrs)) {
            continue;
        }
        let cur_anchor = anchor[&cur];
        for &nbr in ctx.graph.neighbors(cur) {
            if frontier.contains(&nbr) || !traversable.contains(&nbr) {
                continue;
            }
            if !prereqs_satisfied(ctx, nbr, frontier) {
                let mut path_nodes = frontier.clone();
                let mut walk = cur;
                while !frontier.contains(&walk) {
                    path_nodes.insert(walk);
                    let Some(&p) = parent.get(&walk) else {
                        break;
                    };
                    walk = p;
                }
                if !prereqs_satisfied(ctx, nbr, &path_nodes) {
                    continue;
                }
            }
            let attr_inc = u32::from(ctx.graph.node(nbr).is_some_and(|n| n.is_generic_attribute));
            let next_cost = (steps + 1, attrs + attr_inc);
            let better = dist
                .get(&nbr)
                .is_none_or(|&prev| (next_cost, cur) < (prev, parent[&nbr]));
            if better {
                dist.insert(nbr, next_cost);
                parent.insert(nbr, cur);
                anchor.insert(nbr, cur_anchor);
                heap.push(Reverse((next_cost.0, next_cost.1, nbr)));
            }
        }
    }

    FrontierPaths {
        dist,
        parent,
        anchor,
    }
}

fn reconstruct_path(target: u32, frontier: &BTreeSet<u32>, parent: &HashMap<u32, u32>) -> Vec<u32> {
    let mut path = Vec::new();
    let mut cur = target;
    while !frontier.contains(&cur) {
        path.push(cur);
        let Some(&p) = parent.get(&cur) else {
            break;
        };
        cur = p;
    }
    path.reverse();
    path
}

fn schedule_cluster_progression(
    ctx: &OrderContext<'_>,
    state: &mut OrderState,
    targets: &BTreeSet<u32>,
    traversable: &BTreeSet<u32>,
) {
    let mut unallocated: BTreeSet<u32> = targets
        .iter()
        .copied()
        .filter(|id| !state.frontier.contains(id))
        .collect();

    while !unallocated.is_empty() {
        let paths = compute_paths_from_frontier(ctx, &state.frontier, traversable);
        let best_landmark = unallocated
            .iter()
            .copied()
            .filter_map(|nid| {
                let penalty = landmark_penalty(ctx, nid)?;
                let &(steps, attrs) = paths.dist.get(&nid)?;
                let eff_cost = steps * 2 + attrs + penalty;
                let continues_last = steps <= 3
                    && paths
                        .anchor
                        .get(&nid)
                        .is_some_and(|a| state.last_step_nodes.contains(a));
                let pref = ctx.preferred_rank.get(&nid).copied().unwrap_or(usize::MAX);
                Some(((eff_cost, !continues_last, attrs, steps, pref, nid), nid))
            })
            .min_by_key(|(key, _)| *key)
            .map(|(_, nid)| nid);

        if let Some(target_id) = best_landmark {
            let path = reconstruct_path(target_id, &state.frontier, &paths.parent);
            if path.is_empty() {
                break;
            }
            for &nid in &path {
                unallocated.remove(&nid);
            }
            state.commit_path(&path);
            continue;
        }

        let next_node = unallocated
            .iter()
            .copied()
            .filter(|&nid| {
                ctx.graph
                    .neighbors(nid)
                    .iter()
                    .any(|nbr| state.frontier.contains(nbr))
                    && prereqs_satisfied(ctx, nid, &state.frontier)
            })
            .min_by_key(|&nid| {
                let is_attr = ctx.graph.node(nid).is_some_and(|n| n.is_generic_attribute);
                let adj_to_last = state
                    .last_added
                    .is_some_and(|last| ctx.graph.neighbors(nid).contains(&last));
                let adj_to_step = ctx
                    .graph
                    .neighbors(nid)
                    .iter()
                    .any(|nbr| state.last_step_nodes.contains(nbr));
                let pref = ctx.preferred_rank.get(&nid).copied().unwrap_or(usize::MAX);
                (is_attr, !adj_to_last, !adj_to_step, pref, nid)
            });

        let Some(chosen) = next_node else {
            break;
        };
        unallocated.remove(&chosen);
        state.frontier.insert(chosen);
        state.ordered.push(chosen);
        state.last_added = Some(chosen);
        state.last_step_nodes.insert(chosen);
    }
}
