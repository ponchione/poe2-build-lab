use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};

use crate::pob::{DeltaOverride, PobSupervisor};

use super::branches::Set0CutBranchCache;
use super::budget::{available_ws_points_for_set, budget_after, ws_used_for_set};
use super::eval::{check_pass5_snapshots, combat_dps_gain_pct, no_combat_set_regressed};
use super::expansion::{
    ExpansionScan, enumerate_all_ws_expansion_bundles, order_expansion_bundles_for_ws,
    run_expansion_scans,
};
use super::snapshot::{WsSnapshot, ws_delta_options};
use super::types::{
    CandidateMovePlan, CleanBranch, LeafBranchCandidate, RoundCtx, SplitEnv, WeaponSetMoveKind,
};

pub(super) fn collect_direct_expansion_candidates(
    sup: &mut PobSupervisor,
    env: &SplitEnv<'_>,
    round: &RoundCtx<'_>,
    deprioritized_expand_targets: &mut BTreeMap<u8, BTreeSet<u32>>,
    tier_c_blocked_expand_targets: &BTreeMap<u8, BTreeSet<u32>>,
) -> Result<Vec<CandidateMovePlan>> {
    if !env.opts.allow_ws_expansion || env.opts.max_expansion_candidates_per_set == 0 {
        return Ok(Vec::new());
    }
    let mut scans = Vec::new();
    for &ws in env.combat_sets {
        let max_len = available_ws_points_for_set(round.budget, ws).min(env.opts.max_branch_size);
        let mut bundles = enumerate_all_ws_expansion_bundles(
            env.graph,
            round.spec,
            round.grants,
            ws,
            &BTreeSet::new(),
            max_len,
        );
        if let Some(blocked) = tier_c_blocked_expand_targets.get(&ws) {
            bundles.retain(|b| !blocked.contains(&b.target_node_id));
        }
        if bundles.is_empty() {
            continue;
        }
        order_expansion_bundles_for_ws(&mut bundles, deprioritized_expand_targets.get(&ws));
        scans.push(ExpansionScan {
            round,
            target_ws: ws,
            moved: None,
            base_snapshots: round.snapshots.clone(),
            bundles,
        });
    }
    run_expansion_scans(
        sup,
        env,
        &scans,
        deprioritized_expand_targets,
        "direct WS expansion",
    )
}

/// Plans that move one Set 0 branch into a weapon set, and every branch whose move costs the other
/// combat sets little DPS, best first.
pub(super) fn evaluate_set0_branch_removals(
    sup: &mut PobSupervisor,
    env: &SplitEnv<'_>,
    round: &RoundCtx<'_>,
) -> Result<(Vec<CandidateMovePlan>, Vec<CleanBranch>)> {
    let mut branches_by_target: BTreeMap<u8, Vec<LeafBranchCandidate>> = BTreeMap::new();
    let mut unique_branches: Vec<Vec<u32>> = Vec::new();
    let mut unique_branch_idx: BTreeMap<Vec<u32>, usize> = BTreeMap::new();

    let mut max_needed_len = 0usize;
    let mut caps_by_target: Vec<(u8, usize)> = Vec::new();
    for &target_ws in env.combat_sets {
        let ws_used = ws_used_for_set(round.budget, target_ws);
        let remaining_ws_cap = round.budget.weapon_set_cap.saturating_sub(ws_used) as usize;
        if remaining_ws_cap == 0 {
            continue;
        }
        let max_len = remaining_ws_cap.min(env.opts.max_branch_size);
        max_needed_len = max_needed_len.max(max_len);
        caps_by_target.push((target_ws, max_len));
    }

    let mut needed_pairs: BTreeSet<(usize, u8)> = BTreeSet::new();
    if max_needed_len > 0
        && let Some(cache) = Set0CutBranchCache::build(
            env.graph,
            round.spec,
            round.grants,
            max_needed_len,
            env.opts.protect_required_in_set0,
        )
    {
        for (target_ws, max_len) in caps_by_target {
            let branches = cache.enumerate_for_ws(
                round.grants,
                target_ws,
                max_len,
                env.opts.protect_required_in_set0,
            );
            for b in &branches {
                let b_idx = *unique_branch_idx
                    .entry(b.node_ids.clone())
                    .or_insert_with(|| {
                        unique_branches.push(b.node_ids.clone());
                        unique_branches.len() - 1
                    });
                for &ws in env.active_sets {
                    if ws != target_ws {
                        needed_pairs.insert((b_idx, ws));
                    }
                }
            }
            branches_by_target.insert(target_ws, branches);
        }
    }

    let mut remove_snaps: BTreeMap<(usize, u8), WsSnapshot> = BTreeMap::new();
    if !needed_pairs.is_empty() {
        let overrides: Vec<DeltaOverride> = needed_pairs
            .iter()
            .map(|&(b_idx, ws)| round.delta_override(ws, Some(unique_branches[b_idx].clone())))
            .collect();
        let results = sup
            .delta_with_options(&overrides, &ws_delta_options())
            .context("Set 0 branch removal Tier A delta batch failed")?;
        for (pair, res) in needed_pairs.into_iter().zip(&results) {
            remove_snaps.insert(pair, WsSnapshot::from_delta(env.keys, res)?);
        }
    }

    let mut pure_moves: Vec<CandidateMovePlan> = Vec::new();
    let mut clean_branches: Vec<CleanBranch> = Vec::new();
    let has_mom = round.spec.tree.nodes.contains(&45918);

    for (&target_ws, branches) in &branches_by_target {
        for branch in branches {
            let b_idx = unique_branch_idx[&branch.node_ids];
            let mut next_snaps = round.snapshots.clone();
            for &ws in env.active_sets {
                if ws != target_ws {
                    next_snaps.insert(ws, remove_snaps[&(b_idx, ws)].clone());
                }
            }
            if !check_pass5_snapshots(&next_snaps, round.snapshots, env, has_mom) {
                continue;
            }

            let gain_pct = combat_dps_gain_pct(round.snapshots, &next_snaps, env.combat_sets);
            if gain_pct >= env.opts.min_dps_gain_pct
                && no_combat_set_regressed(round.snapshots, &next_snaps, env.combat_sets, 0.5)
            {
                pure_moves.push(CandidateMovePlan {
                    kind: WeaponSetMoveKind::MoveBranchToWeaponSet,
                    moves: vec![(target_ws, branch.node_ids.clone())],
                    expansion: None,
                    priority_score: gain_pct / (branch.node_ids.len().max(1) as f64),
                });
            }

            if no_combat_set_regressed(round.snapshots, &next_snaps, env.combat_sets, 3.0) {
                clean_branches.push(CleanBranch {
                    target_ws,
                    node_ids: branch.node_ids.clone(),
                    snapshots: next_snaps,
                    other_dps_delta_pct: gain_pct,
                });
            }
        }
    }

    clean_branches.sort_by(|a, b| {
        b.other_dps_delta_pct
            .total_cmp(&a.other_dps_delta_pct)
            .then_with(|| b.node_ids.len().cmp(&a.node_ids.len()))
            .then_with(|| a.target_ws.cmp(&b.target_ws))
            .then_with(|| a.node_ids.cmp(&b.node_ids))
    });

    Ok((pure_moves, clean_branches))
}

pub(super) fn collect_paired_split_candidates(
    sup: &mut PobSupervisor,
    env: &SplitEnv<'_>,
    round: &RoundCtx<'_>,
    clean_branches: &[CleanBranch],
    deprioritized_expand_targets: &mut BTreeMap<u8, BTreeSet<u32>>,
) -> Result<Vec<CandidateMovePlan>> {
    if !env.opts.allow_ws_expansion || env.opts.max_expansion_candidates_per_set == 0 {
        return Ok(Vec::new());
    }
    let mut scans = Vec::new();
    for cb in clean_branches.iter().take(env.opts.max_paired_branches) {
        let excluded_set0: BTreeSet<u32> = cb.node_ids.iter().copied().collect();
        let moved_cost = env.graph.paid_main_node_count(cb.node_ids.iter().copied());
        let budget = budget_after(round.budget, &[(cb.target_ws, moved_cost)], None);
        for &other_ws in env.combat_sets {
            if other_ws == cb.target_ws {
                continue;
            }
            let max_len =
                available_ws_points_for_set(&budget, other_ws).min(env.opts.max_branch_size);
            let mut bundles = enumerate_all_ws_expansion_bundles(
                env.graph,
                round.spec,
                round.grants,
                other_ws,
                &excluded_set0,
                max_len,
            );
            if bundles.is_empty() {
                continue;
            }
            order_expansion_bundles_for_ws(
                &mut bundles,
                deprioritized_expand_targets.get(&other_ws),
            );
            scans.push(ExpansionScan {
                round,
                target_ws: other_ws,
                moved: Some(cb),
                base_snapshots: cb.snapshots.clone(),
                bundles,
            });
        }
    }
    run_expansion_scans(
        sup,
        env,
        &scans,
        deprioritized_expand_targets,
        "paired split",
    )
}
