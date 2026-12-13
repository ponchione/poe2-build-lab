use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};

use crate::buildspec::BuildSpec;
use crate::pob::{DeltaOverride, PobSupervisor};
use crate::tree::{PointBudgetSummary, validate_tree_inferred};

use super::budget::{available_ws_points_for_set, move_nodes_set0_to_ws, ws_used_for_set};
use super::eval::{check_pass5_snapshots, combat_dps_gain_pct, no_combat_set_regressed};
use super::snapshot::{WsSnapshot, ws_delta_options};
use super::types::{CandidateMovePlan, CleanBranch, SplitEnv};

#[allow(clippy::too_many_arguments)]
pub(super) fn collect_dual_split_candidates(
    sup: &mut PobSupervisor,
    env: &SplitEnv<'_>,
    current_spec: &BuildSpec,
    budget: &PointBudgetSummary,
    ws_groups: &BTreeMap<u8, usize>,
    current_snapshots: &BTreeMap<u8, WsSnapshot>,
    clean_branches: &[CleanBranch],
    remove_snaps: &BTreeMap<(usize, u8), WsSnapshot>,
    can_refill_later: bool,
    consecutive_dual_splits_without_expand: usize,
) -> Result<Vec<CandidateMovePlan>> {
    let all_combat_already_at_max_branch_headroom = budget.total_points_used
        < env.starting_total_points
        && env
            .combat_sets
            .iter()
            .all(|&ws| available_ws_points_for_set(budget, ws) >= env.opts.max_branch_size);
    if !can_refill_later
        || consecutive_dual_splits_without_expand >= 2
        || all_combat_already_at_max_branch_headroom
        || clean_branches.len() < 2
        || env.active_sets.len() < 2
    {
        return Ok(Vec::new());
    }

    let dual_pool = &clean_branches[..clean_branches.len().min(env.opts.max_paired_branches)];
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
            if b.target_ws == a.target_ws || b.other_dps_delta_pct < -0.05 {
                continue;
            }
            if b.branch.node_ids.iter().any(|nid| set_a.contains(nid)) {
                continue;
            }
            let a_len = a.branch.node_ids.len() as u32;
            let b_len = b.branch.node_ids.len() as u32;
            let new_ws_a = ws_used_for_set(budget, a.target_ws).saturating_add(a_len);
            let new_ws_b = ws_used_for_set(budget, b.target_ws).saturating_add(b_len);
            if new_ws_a > budget.weapon_set_cap || new_ws_b > budget.weapon_set_cap {
                continue;
            }
            let cheap_expandable = env.combat_sets.iter().any(|&ws| {
                let used = if ws == a.target_ws {
                    new_ws_a
                } else if ws == b.target_ws {
                    new_ws_b
                } else {
                    ws_used_for_set(budget, ws)
                };
                used < budget.weapon_set_cap
            });
            if !cheap_expandable {
                continue;
            }
            let mut trial_spec = current_spec.clone();
            move_nodes_set0_to_ws(&mut trial_spec, &a.branch.node_ids, a.target_ws);
            move_nodes_set0_to_ws(&mut trial_spec, &b.branch.node_ids, b.target_ws);
            let (_, trial_legality) = validate_tree_inferred(
                env.graph,
                &trial_spec,
                env.milestone_ctx,
                env.opts.strict_ws_pool,
            );
            if !trial_legality.legal {
                continue;
            }
            let has_expandable_combat_set = env.combat_sets.iter().any(|&ws| {
                ws_used_for_set(&trial_legality.budget, ws) < trial_legality.budget.weapon_set_cap
            });
            if !has_expandable_combat_set {
                continue;
            }
            let extra_sets: Vec<u8> = env
                .active_sets
                .iter()
                .copied()
                .filter(|&ws| ws != a.target_ws && ws != b.target_ws)
                .collect();
            eligible_pairs.push(LegalDualPair { a, b, extra_sets });
        }
    }

    let mut candidates = Vec::new();
    if env.active_sets.len() == 2 {
        for pair in eligible_pairs {
            let mut next_snaps = current_snapshots.clone();
            next_snaps.insert(
                pair.a.target_ws,
                remove_snaps[&(pair.b.b_idx, pair.a.target_ws)].clone(),
            );
            next_snaps.insert(
                pair.b.target_ws,
                remove_snaps[&(pair.a.b_idx, pair.b.target_ws)].clone(),
            );

            let swap_check = check_pass5_snapshots(
                &next_snaps,
                current_snapshots,
                env.has_claimed_mana_sustain,
                env.has_claimed_life_sustain,
                env.profile,
                env.floors,
            );
            if !swap_check.safe {
                continue;
            }
            let gain_pct = combat_dps_gain_pct(current_snapshots, &next_snaps, env.combat_sets);
            if gain_pct >= -0.05 {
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
    } else if !eligible_pairs.is_empty() {
        eligible_pairs.truncate(env.opts.max_paired_branches);
        let mut joint_overrides: Vec<DeltaOverride> = Vec::new();
        let mut joint_meta: Vec<(usize, u8)> = Vec::new();
        for (p_idx, pair) in eligible_pairs.iter().enumerate() {
            let mut union_nodes: Vec<u32> = pair.a.branch.node_ids.clone();
            union_nodes.extend(pair.b.branch.node_ids.iter().copied());
            union_nodes.sort_unstable();
            union_nodes.dedup();
            for &extra_ws in &pair.extra_sets {
                joint_meta.push((p_idx, extra_ws));
                joint_overrides.push(DeltaOverride {
                    remove_nodes: Some(union_nodes.clone()),
                    weapon_set: Some(extra_ws),
                    main_socket_group: Some(ws_groups[&extra_ws]),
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
        let mut extra_snaps_by_pair: BTreeMap<(usize, u8), WsSnapshot> = BTreeMap::new();
        for ((p_idx, extra_ws), res) in joint_meta.into_iter().zip(joint_results.iter()) {
            extra_snaps_by_pair.insert((p_idx, extra_ws), WsSnapshot::from_delta(env.keys, res)?);
        }

        for (p_idx, pair) in eligible_pairs.iter().enumerate() {
            let mut next_snaps = current_snapshots.clone();
            next_snaps.insert(
                pair.a.target_ws,
                remove_snaps[&(pair.b.b_idx, pair.a.target_ws)].clone(),
            );
            next_snaps.insert(
                pair.b.target_ws,
                remove_snaps[&(pair.a.b_idx, pair.b.target_ws)].clone(),
            );
            for &extra_ws in &pair.extra_sets {
                if let Some(s) = extra_snaps_by_pair.get(&(p_idx, extra_ws)) {
                    next_snaps.insert(extra_ws, s.clone());
                }
            }

            let swap_check = check_pass5_snapshots(
                &next_snaps,
                current_snapshots,
                env.has_claimed_mana_sustain,
                env.has_claimed_life_sustain,
                env.profile,
                env.floors,
            );
            if !swap_check.safe {
                continue;
            }
            let gain_pct = combat_dps_gain_pct(current_snapshots, &next_snaps, env.combat_sets);
            if gain_pct >= -0.05
                && no_combat_set_regressed(current_snapshots, &next_snaps, env.combat_sets, 0.5)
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
    }

    Ok(candidates)
}
