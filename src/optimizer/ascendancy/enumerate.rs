use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::tree::{AscendancyTreeInfo, PassiveGraph};

use super::branches::{AscBranchQuery, enumerate_next_ascendancy_branches_impl};
use super::phase_b::expand_skeleton_phase_b;
use super::{AscCandidate, ascendancy_point_cost};

pub(super) struct AscEnumContext<'a> {
    pub graph: &'a PassiveGraph,
    pub asc: &'a AscendancyTreeInfo,
    pub required: &'a BTreeSet<u32>,
    pub locked_variants: &'a BTreeMap<u32, u32>,
    pub seed_variants: &'a BTreeMap<u32, u32>,
    pub allowed: &'a BTreeSet<u32>,
    pub asc_cap: u32,
    pub max_candidates: usize,
}

pub(super) fn enumerate_ascendancy_candidates_with_locks(
    ctx: &AscEnumContext<'_>,
) -> Vec<AscCandidate> {
    let mut gating_variants: BTreeSet<(u32, u32)> = BTreeSet::new();
    for &nid in ctx.allowed {
        if let Some(node) = ctx.graph.node(nid)
            && let Some(vr) = node.variant_requirement
        {
            gating_variants.insert((vr.parent_node_id, vr.effect_id));
        }
    }

    let core_cap = ctx.max_candidates.saturating_mul(4).max(128);
    let mut visited_states: BTreeSet<(Vec<u32>, BTreeMap<u32, u32>)> = BTreeSet::new();
    let mut core_skeletons: Vec<AscCandidate> = Vec::new();
    let branch_q = AscBranchQuery {
        graph: ctx.graph,
        asc: ctx.asc,
        allowed: ctx.allowed,
        gating_variants: &gating_variants,
        locked_variants: ctx.locked_variants,
    };

    fn dfs_core(
        q: &AscBranchQuery<'_>,
        asc_cap: u32,
        core_cap: usize,
        alloc: &BTreeSet<u32>,
        variants: &BTreeMap<u32, u32>,
        visited: &mut BTreeSet<(Vec<u32>, BTreeMap<u32, u32>)>,
        core_skeletons: &mut Vec<AscCandidate>,
    ) {
        if core_skeletons.len() >= core_cap {
            return;
        }
        let sorted_nodes: Vec<u32> = alloc.iter().copied().collect();
        let state_key = (sorted_nodes.clone(), variants.clone());
        if !visited.insert(state_key) {
            return;
        }

        let spent = ascendancy_point_cost(q.graph, &sorted_nodes);
        let remaining = asc_cap.saturating_sub(spent);
        let expansions = enumerate_next_ascendancy_branches_impl(q, alloc, variants, remaining);

        if expansions.is_empty() {
            core_skeletons.push(AscCandidate {
                nodes: sorted_nodes,
                variants: variants.clone(),
                points_used: spent,
            });
            return;
        }

        for (added_nodes, added_variants) in expansions {
            if core_skeletons.len() >= core_cap {
                break;
            }
            let mut next_alloc = alloc.clone();
            next_alloc.extend(added_nodes);
            let mut next_variants = variants.clone();
            next_variants.extend(added_variants);
            dfs_core(
                q,
                asc_cap,
                core_cap,
                &next_alloc,
                &next_variants,
                visited,
                core_skeletons,
            );
        }
    }

    dfs_core(
        &branch_q,
        ctx.asc_cap,
        core_cap,
        ctx.required,
        ctx.seed_variants,
        &mut visited_states,
        &mut core_skeletons,
    );

    core_skeletons.sort_by(|a, b| {
        let a_notables = a
            .nodes
            .iter()
            .filter(|&&nid| ctx.graph.node(nid).is_some_and(|n| n.is_notable))
            .count();
        let b_notables = b
            .nodes
            .iter()
            .filter(|&&nid| ctx.graph.node(nid).is_some_and(|n| n.is_notable))
            .count();
        b.points_used
            .cmp(&a.points_used)
            .then_with(|| b_notables.cmp(&a_notables))
            .then_with(|| a.cmp(b))
    });
    core_skeletons.dedup();
    if core_skeletons.is_empty() {
        return Vec::new();
    }

    let per_skel_cap = ctx.max_candidates.clamp(8, 32);
    let mut queues: Vec<VecDeque<AscCandidate>> = core_skeletons
        .iter()
        .map(|skel| {
            expand_skeleton_phase_b(
                ctx.graph,
                ctx.asc,
                ctx.allowed,
                ctx.locked_variants,
                skel,
                per_skel_cap,
            )
        })
        .collect();

    let mut emitted: Vec<AscCandidate> = Vec::new();
    let mut seen: BTreeSet<(Vec<u32>, BTreeMap<u32, u32>)> = BTreeSet::new();

    for q in &mut queues {
        if emitted.len() >= ctx.max_candidates {
            break;
        }
        while let Some(cand) = q.pop_front() {
            let key = (cand.nodes.clone(), cand.variants.clone());
            if seen.insert(key) {
                emitted.push(cand);
                break;
            }
        }
    }

    while emitted.len() < ctx.max_candidates {
        let mut progressed = false;
        for q in &mut queues {
            if emitted.len() >= ctx.max_candidates {
                break;
            }
            while let Some(cand) = q.pop_front() {
                let key = (cand.nodes.clone(), cand.variants.clone());
                if seen.insert(key) {
                    emitted.push(cand);
                    progressed = true;
                    break;
                }
            }
        }
        if !progressed {
            break;
        }
    }

    emitted.sort();
    emitted.dedup();
    emitted.truncate(ctx.max_candidates);
    emitted
}
