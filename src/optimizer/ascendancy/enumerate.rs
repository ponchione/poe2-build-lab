use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::tree::{AscendancyTreeInfo, PassiveGraph};

use super::branches::enumerate_next_ascendancy_branches_impl;
use super::phase_b::expand_skeleton_phase_b;
use super::{AscCandidate, ascendancy_point_cost};

#[allow(clippy::too_many_arguments)]
pub(super) fn enumerate_ascendancy_candidates_with_locks(
    graph: &PassiveGraph,
    asc: &AscendancyTreeInfo,
    required: &BTreeSet<u32>,
    locked_variants: &BTreeMap<u32, u32>,
    seed_variants: &BTreeMap<u32, u32>,
    allowed: &BTreeSet<u32>,
    asc_cap: u32,
    max_candidates: usize,
) -> Vec<AscCandidate> {
    let mut gating_variants: BTreeSet<(u32, u32)> = BTreeSet::new();
    for &nid in allowed {
        if let Some(node) = graph.node(nid)
            && let Some(vr) = node.variant_requirement
        {
            gating_variants.insert((vr.parent_node_id, vr.effect_id));
        }
    }

    let core_cap = max_candidates.saturating_mul(4).max(128);
    let mut visited_states: BTreeSet<(Vec<u32>, BTreeMap<u32, u32>)> = BTreeSet::new();
    let mut core_skeletons: Vec<AscCandidate> = Vec::new();

    #[allow(clippy::too_many_arguments)]
    fn dfs_core(
        graph: &PassiveGraph,
        asc: &AscendancyTreeInfo,
        allowed: &BTreeSet<u32>,
        gating_variants: &BTreeSet<(u32, u32)>,
        locked_variants: &BTreeMap<u32, u32>,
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

        let spent = ascendancy_point_cost(graph, &sorted_nodes);
        let remaining = asc_cap.saturating_sub(spent);

        let expansions = enumerate_next_ascendancy_branches_impl(
            graph,
            asc,
            allowed,
            alloc,
            variants,
            remaining,
            true,
            Some(gating_variants),
            Some(locked_variants),
        );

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
                graph,
                asc,
                allowed,
                gating_variants,
                locked_variants,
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
        graph,
        asc,
        allowed,
        &gating_variants,
        locked_variants,
        asc_cap,
        core_cap,
        required,
        seed_variants,
        &mut visited_states,
        &mut core_skeletons,
    );

    core_skeletons.sort();
    core_skeletons.dedup();
    if core_skeletons.is_empty() {
        return Vec::new();
    }

    let per_skel_cap = max_candidates.clamp(8, 32);
    let mut queues: Vec<VecDeque<AscCandidate>> = core_skeletons
        .iter()
        .map(|skel| {
            expand_skeleton_phase_b(graph, asc, allowed, locked_variants, skel, per_skel_cap)
        })
        .collect();

    let mut emitted: Vec<AscCandidate> = Vec::new();
    let mut seen: BTreeSet<(Vec<u32>, BTreeMap<u32, u32>)> = BTreeSet::new();

    for q in &mut queues {
        if emitted.len() >= max_candidates {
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

    while emitted.len() < max_candidates {
        let mut progressed = false;
        for q in &mut queues {
            if emitted.len() >= max_candidates {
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
    emitted.truncate(max_candidates);
    emitted
}
