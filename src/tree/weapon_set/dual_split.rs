use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};

use crate::guardrails::types::has_mind_over_matter_spec;
use crate::pob::PobSupervisor;
use crate::tree::validate_tree_inferred;

use super::budget::{
    available_ws_points_for_set, budget_after, move_nodes_set0_to_ws, ws_used_for_set,
};
use super::eval::{check_pass5_snapshots, combat_dps_gain_pct, no_combat_set_regressed};
use super::snapshot::{WsSnapshot, ws_delta_options};
use super::types::{CandidateMovePlan, CleanBranch, RoundCtx, SplitEnv, WeaponSetMoveKind};

pub(super) fn collect_dual_split_candidates(
    sup: &mut PobSupervisor,
    env: &SplitEnv<'_>,
    round: &RoundCtx<'_>,
    clean_branches: &[CleanBranch],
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
        || clean_branches.len() < 2
        || env.active_sets.len() < 2
    {
        return Ok(Vec::new());
    }

    let dual_pool = &clean_branches[..clean_branches.len().min(env.opts.max_paired_branches)];
    let mut eligible_pairs: Vec<(&CleanBranch, &CleanBranch)> = Vec::new();
    for (i, a) in dual_pool.iter().enumerate() {
        if a.other_dps_delta_pct < -0.05 {
            continue;
        }
        let set_a: BTreeSet<u32> = a.node_ids.iter().copied().collect();
        for b in &dual_pool[(i + 1)..] {
            if b.target_ws == a.target_ws
                || b.other_dps_delta_pct < -0.05
                || b.node_ids.iter().any(|nid| set_a.contains(nid))
            {
                continue;
            }
            let cost = |ids: &[u32]| env.graph.paid_main_node_count(ids.iter().copied());
            let after = budget_after(
                round.budget,
                &[
                    (a.target_ws, cost(&a.node_ids)),
                    (b.target_ws, cost(&b.node_ids)),
                ],
                None,
            );
            let cap = after.weapon_set_cap;
            if ws_used_for_set(&after, a.target_ws) > cap
                || ws_used_for_set(&after, b.target_ws) > cap
                || env
                    .combat_sets
                    .iter()
                    .all(|&ws| ws_used_for_set(&after, ws) >= cap)
            {
                continue;
            }
            let mut trial_spec = round.spec.clone();
            move_nodes_set0_to_ws(&mut trial_spec, &a.node_ids, a.target_ws);
            move_nodes_set0_to_ws(&mut trial_spec, &b.node_ids, b.target_ws);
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
            eligible_pairs.push((a, b));
        }
    }

    if eligible_pairs.is_empty() {
        return Ok(Vec::new());
    }

    let is_multi_set = env.active_sets.len() > 2;
    let mut extra_snaps: BTreeMap<usize, BTreeMap<u8, WsSnapshot>> = BTreeMap::new();
    if is_multi_set {
        eligible_pairs.truncate(env.opts.max_paired_branches);
        let mut joint_overrides = Vec::new();
        let mut joint_meta = Vec::new();
        for (p_idx, (a, b)) in eligible_pairs.iter().enumerate() {
            let mut union_nodes = [a.node_ids.as_slice(), b.node_ids.as_slice()].concat();
            union_nodes.sort_unstable();
            for &ws in env.active_sets {
                if ws != a.target_ws && ws != b.target_ws {
                    joint_meta.push((p_idx, ws));
                    joint_overrides.push(round.delta_override(ws, Some(union_nodes.clone())));
                }
            }
        }
        let joint_results = sup
            .delta_with_options(&joint_overrides, &ws_delta_options())
            .context("multi-set DualSplit Tier A delta batch failed")?;
        for ((p_idx, ws), res) in joint_meta.into_iter().zip(&joint_results) {
            let snap = WsSnapshot::from_delta(env.keys, res)?;
            extra_snaps.entry(p_idx).or_default().insert(ws, snap);
        }
    }

    let has_mom = has_mind_over_matter_spec(round.spec);
    let mut candidates = Vec::new();
    for (p_idx, (a, b)) in eligible_pairs.into_iter().enumerate() {
        let mut next_snaps = round.snapshots.clone();
        next_snaps.insert(a.target_ws, b.snapshots[&a.target_ws].clone());
        next_snaps.insert(b.target_ws, a.snapshots[&b.target_ws].clone());
        next_snaps.extend(extra_snaps.remove(&p_idx).unwrap_or_default());

        if !check_pass5_snapshots(&next_snaps, round.snapshots, env, has_mom) {
            continue;
        }
        let gain_pct = combat_dps_gain_pct(round.snapshots, &next_snaps, env.combat_sets);
        if gain_pct >= -0.05
            && (!is_multi_set
                || no_combat_set_regressed(round.snapshots, &next_snaps, env.combat_sets, 0.5))
        {
            let freed = a.node_ids.len().min(b.node_ids.len()) as f64;
            candidates.push(CandidateMovePlan {
                kind: WeaponSetMoveKind::DualBranchSplit,
                moves: vec![
                    (a.target_ws, a.node_ids.clone()),
                    (b.target_ws, b.node_ids.clone()),
                ],
                expansion: None,
                priority_score: gain_pct + 0.01 * freed,
            });
        }
    }

    Ok(candidates)
}
