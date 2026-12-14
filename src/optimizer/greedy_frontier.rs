use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use crate::buildspec::BuildSpec;
use crate::tree::item_effects::collect_radius_allocatable_set0_nodes;
use crate::tree::{
    AscendancyTreeInfo, EngineTreeGrants, PassiveGraph, PassiveNode, VariantRequirement,
};

use super::greedy::{CandidateTargetKind, PathBundle};

/// Enumerates all legal Weapon Set 0 candidate path bundles (notables, keystones, and jewel
/// sockets) reachable from the spec's current Set-0 tree within `max_cost` points.
pub fn enumerate_candidate_bundles(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    engine_grants: &EngineTreeGrants,
    max_cost: u32,
    remaining_budget: u32,
    allow_keystones: bool,
    blocked_nodes: &BTreeSet<u32>,
) -> Vec<PathBundle> {
    let effective_limit = max_cost.min(remaining_budget);
    if effective_limit == 0 {
        return Vec::new();
    }

    let Some(ctx) = build_frontier_context(graph, spec, engine_grants, blocked_nodes) else {
        return Vec::new();
    };
    let mut bfs = FrontierBfs::new(&ctx);
    bfs.expand_to(graph, &ctx, effective_limit, allow_keystones);
    collect_bundles_from_bfs(
        graph,
        spec,
        &ctx,
        &bfs,
        remaining_budget,
        allow_keystones,
        0,
    )
}

pub(crate) fn collect_bundles_from_bfs(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    ctx: &FrontierContext<'_>,
    bfs: &FrontierBfs,
    remaining_budget: u32,
    allow_keystones: bool,
    min_depth_exclusive: u32,
) -> Vec<PathBundle> {
    let mut bundles: Vec<PathBundle> = Vec::new();
    let mut visited_ids: Vec<u32> = bfs
        .dist
        .iter()
        .filter_map(|(&nid, &d)| (d > min_depth_exclusive).then_some(nid))
        .collect();
    visited_ids.sort_unstable();

    for nid in visited_ids {
        let Some(node) = ctx.resolve(graph, nid) else {
            continue;
        };

        let kind = if node.is_jewel_socket {
            CandidateTargetKind::JewelSocket
        } else if node.is_keystone {
            if !allow_keystones {
                continue;
            }
            CandidateTargetKind::Keystone
        } else if node.is_notable {
            CandidateTargetKind::Notable
        } else {
            continue;
        };

        let path_nodes = reconstruct_bundle_nodes(bfs, nid);
        let point_cost = bundle_point_cost(graph, ctx, &path_nodes);
        if point_cost == 0 || point_cost > remaining_budget {
            continue;
        }

        let benchmark_socket_id =
            find_empty_jewel_socket_in_bundle(graph, ctx, spec, nid, &path_nodes);
        let generic_attribute_nodes: Vec<u32> = path_nodes
            .iter()
            .copied()
            .filter(|&id| {
                ctx.resolve(graph, id)
                    .is_some_and(|n| n.is_generic_attribute)
            })
            .collect();

        bundles.push(PathBundle {
            target_node_id: nid,
            target_name: node.name.clone(),
            target_kind: kind,
            nodes: path_nodes,
            generic_attribute_nodes,
            point_cost,
            benchmark_socket_id,
        });
    }

    bundles.sort_by_key(|b| b.target_node_id);
    bundles
}

pub(crate) fn enumerate_adjacent_small_bundles(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    engine_grants: &EngineTreeGrants,
    remaining_budget: u32,
    blocked_nodes: &BTreeSet<u32>,
) -> Vec<PathBundle> {
    if remaining_budget == 0 {
        return Vec::new();
    }
    let Some(ctx) = build_frontier_context(graph, spec, engine_grants, blocked_nodes) else {
        return Vec::new();
    };

    let mut neighbor_ids: BTreeSet<u32> = ctx
        .radius_allocatable
        .iter()
        .copied()
        .filter(|&nid| ctx.is_traversable_for_set0(graph, nid, false))
        .collect();
    for &src in ctx.main_roots.iter().chain(ctx.alloc_main_set0.iter()) {
        for &nbr in graph.neighbors(src) {
            if !ctx.alloc_main_set0.contains(&nbr)
                && !ctx.main_roots.contains(&nbr)
                && ctx.is_traversable_for_set0(graph, nbr, false)
            {
                neighbor_ids.insert(nbr);
            }
        }
    }
    neighbor_ids
        .into_iter()
        .filter_map(|nid| {
            let node = ctx.resolve(graph, nid)?;
            if node.is_notable || node.is_keystone || node.is_jewel_socket {
                return None;
            }
            let nodes = vec![nid];
            let point_cost = bundle_point_cost(graph, &ctx, &nodes);
            if point_cost == 0 || point_cost > remaining_budget {
                return None;
            }
            let generic_attribute_nodes = node
                .is_generic_attribute
                .then_some(nid)
                .into_iter()
                .collect();
            Some(PathBundle {
                target_node_id: nid,
                target_name: node.name.clone(),
                target_kind: CandidateTargetKind::SmallPassive,
                nodes,
                generic_attribute_nodes,
                point_cost,
                benchmark_socket_id: None,
            })
        })
        .collect()
}

pub(crate) fn find_nearest_unallocated_jewel_socket(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    engine_grants: &EngineTreeGrants,
    blocked_nodes: &BTreeSet<u32>,
) -> Option<u32> {
    let ctx = build_frontier_context(graph, spec, engine_grants, blocked_nodes)?;
    let mut bfs = FrontierBfs::new(&ctx);
    let (mut found_depth, mut best_nid) = (None, None);
    while let Some(u) = bfs.queue.pop_front() {
        let du = bfs.dist[&u];
        if du >= 40 || found_depth.is_some_and(|fd| du >= fd) {
            break;
        }
        if du > 0 && ctx.resolve(graph, u).is_some_and(|n| n.is_keystone) {
            continue;
        }
        for &v in graph.neighbors(u) {
            if bfs.dist.contains_key(&v) || !ctx.is_traversable_for_set0(graph, v, false) {
                continue;
            }
            let dv = du + 1;
            bfs.dist.insert(v, dv);
            let node = ctx.resolve(graph, v);
            if !spec.tree.jewels.contains_key(&v) && node.is_some_and(|n| n.is_jewel_socket) {
                found_depth = Some(dv);
                best_nid = Some(best_nid.map_or(v, |prev: u32| prev.min(v)));
            }
            if found_depth.is_none() && !node.is_some_and(|n| n.is_keystone) {
                bfs.queue.push_back(v);
            }
        }
    }
    best_nid
}

pub(crate) struct FrontierContext<'a> {
    pub(crate) class_name: String,
    pub(crate) asc_info: Option<&'a AscendancyTreeInfo>,
    pub(crate) main_roots: BTreeSet<u32>,
    pub(crate) alloc_main_set0: BTreeSet<u32>,
    radius_allocatable: BTreeSet<u32>,
    ws_non_zero: BTreeSet<u32>,
    all_allocated_and_roots: BTreeSet<u32>,
    variants: &'a BTreeMap<u32, u32>,
    blocked_nodes: &'a BTreeSet<u32>,
}

impl<'a> FrontierContext<'a> {
    pub(crate) fn resolve<'g>(&self, graph: &'g PassiveGraph, nid: u32) -> Option<&'g PassiveNode> {
        graph.resolve_node_ref(
            nid,
            Some(&self.class_name),
            self.asc_info.map(|a| a.id.as_str()),
        )
    }

    fn is_traversable_for_set0(
        &self,
        graph: &PassiveGraph,
        nid: u32,
        allow_keystones: bool,
    ) -> bool {
        let Some(node) = self.resolve(graph, nid) else {
            return false;
        };
        if node.ascendancy_id.is_some()
            || node.is_unallocatable()
            || node.is_blighted
            || node.is_start_node()
            || node.is_multiple_choice_variant
            || node.is_multiple_choice_option
            || self.ws_non_zero.contains(&nid)
            || self.blocked_nodes.contains(&nid)
        {
            return false;
        }
        if node.is_keystone && !allow_keystones {
            return false;
        }
        if let Some(ref req_asc) = node.unlock_constraint_ascendancy
            && self
                .asc_info
                .is_none_or(|a| a.id != *req_asc && a.base_ascendancy_id != *req_asc)
        {
            return false;
        }
        if let Some(VariantRequirement {
            parent_node_id,
            effect_id,
        }) = node.variant_requirement
            && (!self.all_allocated_and_roots.contains(&parent_node_id)
                || self.variants.get(&parent_node_id).copied() != Some(effect_id))
        {
            return false;
        }
        node.unlock_constraint_nodes
            .iter()
            .all(|req| self.all_allocated_and_roots.contains(req))
    }
}

pub(crate) fn build_frontier_context<'a>(
    graph: &'a PassiveGraph,
    spec: &'a BuildSpec,
    engine_grants: &EngineTreeGrants,
    blocked_nodes: &'a BTreeSet<u32>,
) -> Option<FrontierContext<'a>> {
    let class_info = graph.class(&spec.character.class)?;
    let asc_info = if spec.character.ascendancy.is_empty() {
        None
    } else {
        graph
            .ascendancy(&spec.character.ascendancy)
            .filter(|a| a.class_name == class_info.name)
    };

    let mut main_roots: BTreeSet<u32> = BTreeSet::new();
    main_roots.insert(class_info.start_node_id);
    for &alt in &engine_grants.alternate_class_start_nodes {
        if graph.node(alt).is_some_and(PassiveNode::is_class_start) {
            main_roots.insert(alt);
        }
    }

    let ws_non_zero: BTreeSet<u32> = spec
        .tree
        .weapon_set_1
        .iter()
        .chain(spec.tree.weapon_set_2.iter())
        .chain(spec.tree.weapon_set_3.iter())
        .copied()
        .collect();

    let alloc_main_set0: BTreeSet<u32> = spec
        .tree
        .nodes
        .iter()
        .copied()
        .filter(|&id| {
            !ws_non_zero.contains(&id)
                && graph.node(id).is_some_and(|n| {
                    n.ascendancy_id.is_none() && !n.is_start_node() && !n.is_blighted
                })
        })
        .collect();

    let mut all_allocated_and_roots: BTreeSet<u32> = BTreeSet::new();
    all_allocated_and_roots.extend(main_roots.iter().copied());
    if let Some(asc) = asc_info {
        all_allocated_and_roots.insert(asc.start_node_id);
    }
    all_allocated_and_roots.extend(spec.tree.nodes.iter().copied());
    all_allocated_and_roots.extend(ws_non_zero.iter().copied());

    let radius_allocatable = collect_radius_allocatable_set0_nodes(
        graph,
        spec,
        &alloc_main_set0,
        &all_allocated_and_roots,
    );
    Some(FrontierContext {
        class_name: class_info.name.clone(),
        asc_info,
        main_roots,
        alloc_main_set0,
        radius_allocatable,
        ws_non_zero,
        all_allocated_and_roots,
        variants: &spec.tree.variants,
        blocked_nodes,
    })
}

pub(crate) struct FrontierBfs {
    pub(crate) dist: HashMap<u32, u32>,
    parent: HashMap<u32, u32>,
    queue: VecDeque<u32>,
}

impl FrontierBfs {
    pub(crate) fn new(ctx: &FrontierContext<'_>) -> Self {
        let (mut dist, mut queue) = (HashMap::new(), VecDeque::new());
        for &s in ctx.main_roots.iter().chain(ctx.alloc_main_set0.iter()) {
            if dist.insert(s, 0).is_none() {
                queue.push_back(s);
            }
        }
        Self {
            dist,
            parent: HashMap::new(),
            queue,
        }
    }

    pub(crate) fn expand_to(
        &mut self,
        graph: &PassiveGraph,
        ctx: &FrontierContext<'_>,
        max_depth: u32,
        allow_keystones: bool,
    ) {
        if max_depth >= 1 {
            for &nid in &ctx.radius_allocatable {
                if !self.dist.contains_key(&nid)
                    && ctx.is_traversable_for_set0(graph, nid, allow_keystones)
                {
                    self.dist.insert(nid, 1);
                    if !ctx.resolve(graph, nid).is_some_and(|n| n.is_keystone) {
                        self.queue.push_back(nid);
                    }
                }
            }
        }
        while let Some(&u) = self.queue.front() {
            let du = self.dist[&u];
            if du >= max_depth {
                break;
            }
            self.queue.pop_front();
            if du > 0 && ctx.resolve(graph, u).is_some_and(|n| n.is_keystone) {
                continue;
            }
            for &v in graph.neighbors(u) {
                if self.dist.contains_key(&v)
                    || !ctx.is_traversable_for_set0(graph, v, allow_keystones)
                {
                    continue;
                }
                self.dist.insert(v, du + 1);
                self.parent.insert(v, u);
                if !ctx.resolve(graph, v).is_some_and(|n| n.is_keystone) {
                    self.queue.push_back(v);
                }
            }
        }
    }
}

fn reconstruct_bundle_nodes(bfs: &FrontierBfs, target: u32) -> Vec<u32> {
    let mut nodes: Vec<u32> = Vec::new();
    let mut curr = target;
    while bfs.dist.get(&curr).copied().unwrap_or(0) > 0 {
        nodes.push(curr);
        match bfs.parent.get(&curr) {
            Some(&prev) => curr = prev,
            None => break,
        }
    }
    nodes.sort_unstable();
    nodes.dedup();
    nodes
}

fn bundle_point_cost(graph: &PassiveGraph, ctx: &FrontierContext<'_>, nodes: &[u32]) -> u32 {
    nodes
        .iter()
        .filter(|&&nid| {
            ctx.resolve(graph, nid)
                .is_some_and(|n| !n.is_free && !n.is_start_node())
        })
        .count() as u32
}

fn find_empty_jewel_socket_in_bundle(
    graph: &PassiveGraph,
    ctx: &FrontierContext<'_>,
    spec: &BuildSpec,
    target_node_id: u32,
    bundle_nodes: &[u32],
) -> Option<u32> {
    std::iter::once(target_node_id)
        .chain(bundle_nodes.iter().copied())
        .find(|&nid| {
            ctx.resolve(graph, nid).is_some_and(|n| n.is_jewel_socket)
                && !spec.tree.jewels.contains_key(&nid)
        })
}
