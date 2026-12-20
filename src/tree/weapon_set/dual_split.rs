use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};

use crate::pob::{DeltaOverride, PobSupervisor};
use crate::tree::validate_tree_inferred;

use super::budget::{
    available_ws_points_for_set, move_nodes_set0_to_ws, non_free_node_count, ws_used_for_set,
};
use super::candidates::BranchRemovalEval;
use super::eval::{check_pass5_snapshots, combat_dps_gain_pct, no_combat_set_regressed};
use super::snapshot::{WsSnapshot, ws_delta_options};
use super::types::{CandidateMovePlan, CleanBranch, RoundCtx, SplitEnv};

pub(super) fn collect_dual_split_candidates(
    sup: &mut PobSupervisor,
    env: &SplitEnv<'_>,
    round: &RoundCtx<'_>,
    removals: &BranchRemovalEval,
    can_refill_later: bool,
    consecutive_dual_splits_without_expand: usize,
) -> Result<Vec<CandidateMovePlan>> {
    let all_combat_already_at_max_branch_headroom =
        round.budget.total_points_used < env.starting_total_points
            && env.combat_sets.iter().all(|&ws| {
                available_ws_points_for_set(round.budget, ws) >= env.opts.max_branch_size
            });
    if !can_refill_later
        || consecutive_dual_splits_without_expand >= 2
        || all_combat_already_at_max_branch_headroom
        || removals.clean_branches.len() < 2
        || env.active_sets.len() < 2
    {
        return Ok(Vec::new());
    }

    let dual_pool = &removals.clean_branches[..removals
        .clean_branches
        .len()
        .min(env.opts.max_paired_branches)];
    struct LegalDualPair<'a> {
        a: &'a CleanBranch,
        b: &'a CleanBranch,
        extra_sets: Vec<u8>,
    }
    let mut eligible_pairs: Vec<LegalDualPair<'_>> = Vec::new();
    for (i, a) in dual_pool.iter().enumerate() {
        if a.other_dps_delta_pct < -0.05 {
            continue;
        }
        let set_a: BTreeSet<u32> = a.branch.node_ids.iter().copied().collect();
        for b in &dual_pool[(i + 1)..] {
            if b.target_ws == a.target_ws
                || b.other_dps_delta_pct < -0.05
                || b.branch.node_ids.iter().any(|nid| set_a.contains(nid))
            {
                continue;
            }
            let a_len = non_free_node_count(env.graph, &a.branch.node_ids);
            let b_len = non_free_node_count(env.graph, &b.branch.node_ids);
            let new_ws_a = ws_used_for_set(round.budget, a.target_ws).saturating_add(a_len);
            let new_ws_b = ws_used_for_set(round.budget, b.target_ws).saturating_add(b_len);
            if new_ws_a > round.budget.weapon_set_cap || new_ws_b > round.budget.weapon_set_cap {
                continue;
            }
            let cheap_expandable = env.combat_sets.iter().any(|&ws| {
                let used = if ws == a.target_ws {
                    new_ws_a
                } else if ws == b.target_ws {
                    new_ws_b
                } else {
                    ws_used_for_set(round.budget, ws)
                };
                used < round.budget.weapon_set_cap
            });
            if !cheap_expandable {
                continue;
            }
            let mut trial_spec = round.spec.clone();
            move_nodes_set0_to_ws(&mut trial_spec, &a.branch.node_ids, a.target_ws);
            move_nodes_set0_to_ws(&mut trial_spec, &b.branch.node_ids, b.target_ws);
            let (_, trial_legality) = validate_tree_inferred(
                env.graph,
                &trial_spec,
                env.milestone_ctx,
                env.opts.strict_ws_pool,
            );
            if !trial_legality.legal
                || !env.combat_sets.iter().any(|&ws| {
                    ws_used_for_set(&trial_legality.budget, ws)
                        < trial_legality.budget.weapon_set_cap
                })
            {
                continue;
            }
            let extra_sets = env
                .active_sets
                .iter()
                .copied()
                .filter(|&ws| ws != a.target_ws && ws != b.target_ws)
                .collect();
            eligible_pairs.push(LegalDualPair { a, b, extra_sets });
        }
    }

    if eligible_pairs.is_empty() {
        return Ok(Vec::new());
    }

    let is_multi_set = env.active_sets.len() > 2;
    let mut extra_snaps_by_pair: BTreeMap<(usize, u8), WsSnapshot> = BTreeMap::new();
    if is_multi_set {
        eligible_pairs.truncate(env.opts.max_paired_branches);
        let mut joint_overrides = Vec::new();
        let mut joint_meta = Vec::new();
        for (p_idx, pair) in eligible_pairs.iter().enumerate() {
            let mut union_nodes = pair.a.branch.node_ids.clone();
            union_nodes.extend(pair.b.branch.node_ids.iter().copied());
            union_nodes.sort_unstable();
            union_nodes.dedup();
            for &extra_ws in &pair.extra_sets {
                joint_meta.push((p_idx, extra_ws));
                joint_overrides.push(DeltaOverride {
                    remove_nodes: Some(union_nodes.clone()),
                    weapon_set: Some(extra_ws),
                    main_socket_group: Some(round.ws_groups[&extra_ws]),
                    use_full_dps: Some(false),
                    skip_ehp: Some(false),
                    ..Default::default()
                });
            }
        }
        let delta_opts = ws_delta_options();
        let joint_results = sup
            .delta_with_options(&joint_overrides, &delta_opts)
            .context("multi-set DualSplit Tier A delta batch failed")?;
        for ((p_idx, extra_ws), res) in joint_meta.into_iter().zip(joint_results.iter()) {
            extra_snaps_by_pair.insert((p_idx, extra_ws), WsSnapshot::from_delta(env.keys, res)?);
        }
    }

    let has_mom = crate::guardrails::types::has_mind_over_matter_spec(round.spec);
    let mut candidates = Vec::new();
    for (p_idx, pair) in eligible_pairs.iter().enumerate() {
        let mut next_snaps = round.snapshots.clone();
        next_snaps.insert(
            pair.a.target_ws,
            removals.remove_snaps[&(pair.b.b_idx, pair.a.target_ws)].clone(),
        );
        next_snaps.insert(
            pair.b.target_ws,
            removals.remove_snaps[&(pair.a.b_idx, pair.b.target_ws)].clone(),
        );
        for &extra_ws in &pair.extra_sets {
            if let Some(s) = extra_snaps_by_pair.get(&(p_idx, extra_ws)) {
                next_snaps.insert(extra_ws, s.clone());
            }
        }

        if !check_pass5_snapshots(&next_snaps, round.snapshots, env, has_mom) {
            continue;
        }
        let gain_pct = combat_dps_gain_pct(round.snapshots, &next_snaps, env.combat_sets);
        if gain_pct >= -0.05
            && (!is_multi_set
                || no_combat_set_regressed(round.snapshots, &next_snaps, env.combat_sets, 0.5))
        {
            let freed = pair
                .a
                .branch
                .node_ids
                .len()
                .min(pair.b.branch.node_ids.len()) as f64;
            candidates.push(CandidateMovePlan::DualSplit {
                ws_a: pair.a.target_ws,
                branch_a: pair.a.branch.clone(),
                ws_b: pair.b.target_ws,
                branch_b: pair.b.branch.clone(),
                priority_score: gain_pct + 0.01 * freed,
            });
        }
    }

    Ok(candidates)
}
