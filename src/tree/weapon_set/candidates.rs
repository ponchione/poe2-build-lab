use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};

use crate::buildspec::BuildSpec;
use crate::pob::{DeltaOverride, PobSupervisor};
use crate::tree::{EngineTreeGrants, PointBudgetSummary};

use super::branches::enumerate_set0_leaf_branches;
use super::budget::{available_ws_points_after_move, available_ws_points_for_set, ws_used_for_set};
use super::eval::{check_pass5_snapshots, combat_dps_gain_pct, no_combat_set_regressed};
use super::expansion::{ExpansionScanRequest, scan_expansion_windows_for_ws};
use super::snapshot::WsSnapshot;
use super::types::{CandidateMovePlan, CleanBranch, LeafBranchCandidate, SplitEnv};

pub(super) struct BranchRemovalEval {
    pub(super) pure_moves: Vec<CandidateMovePlan>,
    pub(super) clean_branches: Vec<CleanBranch>,
    pub(super) remove_snaps: BTreeMap<(usize, u8), WsSnapshot>,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn collect_direct_expansion_candidates(
    sup: &mut PobSupervisor,
    env: &SplitEnv<'_>,
    current_spec: &BuildSpec,
    grants: &EngineTreeGrants,
    budget: &PointBudgetSummary,
    ws_groups: &BTreeMap<u8, usize>,
    current_snapshots: &BTreeMap<u8, WsSnapshot>,
    deprioritized_expand_targets: &mut BTreeMap<u8, BTreeSet<u32>>,
    tier_c_blocked_expand_targets: &BTreeMap<u8, BTreeSet<u32>>,
) -> Result<Vec<CandidateMovePlan>> {
    let mut candidates = Vec::new();
    if !env.opts.allow_ws_expansion || env.opts.max_expansion_candidates_per_set == 0 {
        return Ok(candidates);
    }

    let empty_excl = BTreeSet::new();
    for &ws in env.combat_sets {
        let avail = available_ws_points_for_set(budget, ws);
        if avail == 0 {
            continue;
        }
        let max_len = avail.min(env.opts.max_branch_size);
        let deprioritized = deprioritized_expand_targets.entry(ws).or_default();
        let blocked = tier_c_blocked_expand_targets.get(&ws);
        let req = ExpansionScanRequest {
            spec: current_spec,
            grants,
            target_ws: ws,
            ws_group: ws_groups[&ws],
            excluded_set0: &empty_excl,
            remove_nodes: None,
            base_ws_snap: &current_snapshots[&ws],
            base_snapshots_for_check: current_snapshots.clone(),
            current_snapshots,
            max_len,
            blocked_targets: blocked,
            record_all_rejects_as_deprioritized: true,
        };
        let window_cands = scan_expansion_windows_for_ws(
            sup,
            env,
            req,
            deprioritized,
            |bundle, chosen_attributes, priority_score| CandidateMovePlan::Expand {
                target_ws: ws,
                bundle,
                chosen_attributes,
                priority_score,
            },
        )
        .with_context(|| format!("WS{ws} expansion Tier A delta batch failed"))?;
        candidates.extend(window_cands);
    }
    Ok(candidates)
}

pub(super) fn evaluate_set0_branch_removals(
    sup: &mut PobSupervisor,
    env: &SplitEnv<'_>,
    current_spec: &BuildSpec,
    grants: &EngineTreeGrants,
    budget: &PointBudgetSummary,
    ws_groups: &BTreeMap<u8, usize>,
    current_snapshots: &BTreeMap<u8, WsSnapshot>,
) -> Result<BranchRemovalEval> {
    let mut branches_by_target: BTreeMap<u8, Vec<LeafBranchCandidate>> = BTreeMap::new();
    let mut unique_branches: Vec<Vec<u32>> = Vec::new();
    let mut unique_branch_idx: BTreeMap<Vec<u32>, usize> = BTreeMap::new();

    for &target_ws in env.combat_sets {
        let ws_used = ws_used_for_set(budget, target_ws);
        let remaining_ws_cap = budget.weapon_set_cap.saturating_sub(ws_used) as usize;
        if remaining_ws_cap == 0 {
            continue;
        }
        let max_len = remaining_ws_cap.min(env.opts.max_branch_size);
        let branches = enumerate_set0_leaf_branches(
            env.graph,
            current_spec,
            grants,
            target_ws,
            max_len,
            env.opts.protect_required_in_set0,
        );
        for b in &branches {
            if !unique_branch_idx.contains_key(&b.node_ids) {
                let idx = unique_branches.len();
                unique_branch_idx.insert(b.node_ids.clone(), idx);
                unique_branches.push(b.node_ids.clone());
            }
        }
        branches_by_target.insert(target_ws, branches);
    }

    let mut remove_snaps: BTreeMap<(usize, u8), WsSnapshot> = BTreeMap::new();
    if !unique_branches.is_empty() {
        let mut batch_meta: Vec<(usize, u8)> = Vec::new();
        let mut overrides: Vec<DeltaOverride> = Vec::new();
        for (b_idx, branch_nodes) in unique_branches.iter().enumerate() {
            for &ws in env.active_sets {
                batch_meta.push((b_idx, ws));
                overrides.push(DeltaOverride {
                    remove_nodes: Some(branch_nodes.clone()),
                    weapon_set: Some(ws),
                    main_socket_group: Some(ws_groups[&ws]),
                    use_full_dps: Some(false),
                    skip_ehp: Some(false),
                    ..Default::default()
                });
            }
        }
        let results = sup
            .delta(&overrides)
            .context("Set 0 branch removal Tier A delta batch failed")?;
        for ((b_idx, ws), res) in batch_meta.into_iter().zip(results.iter()) {
            let snap = WsSnapshot::from_delta(env.keys, res)?;
            remove_snaps.insert((b_idx, ws), snap);
        }
    }

    let mut pure_moves: Vec<CandidateMovePlan> = Vec::new();
    let mut clean_branches: Vec<CleanBranch> = Vec::new();

    for (&target_ws, branches) in &branches_by_target {
        for branch in branches {
            let b_idx = unique_branch_idx[&branch.node_ids];
            let mut next_snaps = current_snapshots.clone();
            for &ws in env.active_sets {
                if ws != target_ws {
                    next_snaps.insert(ws, remove_snaps[&(b_idx, ws)].clone());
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
            if gain_pct >= env.opts.min_dps_gain_pct
                && no_combat_set_regressed(current_snapshots, &next_snaps, env.combat_sets, 0.5)
            {
                pure_moves.push(CandidateMovePlan::PureMove {
                    target_ws,
                    branch: branch.clone(),
                    priority_score: gain_pct / (branch.node_ids.len().max(1) as f64),
                });
            }

            if no_combat_set_regressed(current_snapshots, &next_snaps, env.combat_sets, 3.0) {
                clean_branches.push(CleanBranch {
                    target_ws,
                    branch: branch.clone(),
                    b_idx,
                    other_dps_delta_pct: gain_pct,
                });
            }
        }
    }

    clean_branches.sort_by(|a, b| {
        b.other_dps_delta_pct
            .total_cmp(&a.other_dps_delta_pct)
            .then_with(|| b.branch.node_ids.len().cmp(&a.branch.node_ids.len()))
            .then_with(|| a.target_ws.cmp(&b.target_ws))
            .then_with(|| a.branch.node_ids.cmp(&b.branch.node_ids))
    });

    Ok(BranchRemovalEval {
        pure_moves,
        clean_branches,
        remove_snaps,
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn collect_paired_split_candidates(
    sup: &mut PobSupervisor,
    env: &SplitEnv<'_>,
    current_spec: &BuildSpec,
    grants: &EngineTreeGrants,
    budget: &PointBudgetSummary,
    ws_groups: &BTreeMap<u8, usize>,
    current_snapshots: &BTreeMap<u8, WsSnapshot>,
    clean_branches: &[CleanBranch],
    remove_snaps: &BTreeMap<(usize, u8), WsSnapshot>,
    deprioritized_expand_targets: &mut BTreeMap<u8, BTreeSet<u32>>,
) -> Result<Vec<CandidateMovePlan>> {
    let mut candidates = Vec::new();
    if !env.opts.allow_ws_expansion
        || env.opts.max_expansion_candidates_per_set == 0
        || clean_branches.is_empty()
    {
        return Ok(candidates);
    }

    let top_clean = &clean_branches[..clean_branches.len().min(env.opts.max_paired_branches)];
    for cb in top_clean {
        let moved_len = cb.branch.node_ids.len() as u32;
        let excluded_set0: BTreeSet<u32> = cb.branch.node_ids.iter().copied().collect();

        for &other_ws in env.combat_sets {
            if other_ws == cb.target_ws {
                continue;
            }
            let avail_other =
                available_ws_points_after_move(budget, cb.target_ws, moved_len, other_ws);
            if avail_other == 0 {
                continue;
            }
            let max_len = avail_other.min(env.opts.max_branch_size);
            let mut base_snaps_for_check = current_snapshots.clone();
            for &ws in env.active_sets {
                if ws != cb.target_ws && ws != other_ws {
                    base_snaps_for_check.insert(ws, remove_snaps[&(cb.b_idx, ws)].clone());
                }
            }
            let post_rem_snap = &remove_snaps[&(cb.b_idx, other_ws)];
            let deprioritized = deprioritized_expand_targets.entry(other_ws).or_default();
            let req = ExpansionScanRequest {
                spec: current_spec,
                grants,
                target_ws: other_ws,
                ws_group: ws_groups[&other_ws],
                excluded_set0: &excluded_set0,
                remove_nodes: Some(&cb.branch.node_ids),
                base_ws_snap: post_rem_snap,
                base_snapshots_for_check: base_snaps_for_check,
                current_snapshots,
                max_len,
                blocked_targets: None,
                record_all_rejects_as_deprioritized: false,
            };
            let window_cands = scan_expansion_windows_for_ws(
                sup,
                env,
                req,
                deprioritized,
                |bundle, chosen_attributes, priority_score| CandidateMovePlan::PairedSplit {
                    moved_to_ws: cb.target_ws,
                    branch: cb.branch.clone(),
                    added_to_ws: other_ws,
                    bundle,
                    chosen_attributes,
                    priority_score,
                },
            )
            .with_context(|| {
                format!(
                    "paired split (Set0->WS{}, expand WS{}) Tier A delta batch failed",
                    cb.target_ws, other_ws
                )
            })?;
            candidates.extend(window_cands);
        }
    }
    Ok(candidates)
}
