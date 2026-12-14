use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};

use crate::buildspec::BuildSpec;
use crate::pob::{AttributeChoice, DeltaOverride, PobSupervisor};
use crate::tree::{EngineTreeGrants, PointBudgetSummary};

use super::branches::Set0CutBranchCache;
use super::budget::{
    available_ws_points_after_move, available_ws_points_for_set, non_free_node_count,
    ws_used_for_set,
};
use super::eval::{check_pass5_snapshots, combat_dps_gain_pct, no_combat_set_regressed};
use super::expansion::{
    ExpansionScanRequest, build_expansion_window_overrides, enumerate_all_ws_expansion_bundles,
    evaluate_expansion_window_results, order_expansion_bundles_for_ws,
    scan_preordered_expansion_windows,
};
use super::snapshot::{WsSnapshot, ws_delta_options};
use super::types::{
    CandidateMovePlan, CleanBranch, LeafBranchCandidate, SplitEnv, WsExpansionBundle,
};

pub(super) struct BranchRemovalEval {
    pub(super) pure_moves: Vec<CandidateMovePlan>,
    pub(super) clean_branches: Vec<CleanBranch>,
    pub(super) remove_snaps: BTreeMap<(usize, u8), WsSnapshot>,
}

struct PendingExpansionWindow<'a, M> {
    target_ws: u8,
    meta: M,
    req: ExpansionScanRequest<'a>,
    bundles: Vec<WsExpansionBundle>,
    first_window_len: usize,
    first_chosen_attrs: Vec<BTreeMap<u32, AttributeChoice>>,
}

fn run_batched_expansion_windows<M>(
    sup: &mut PobSupervisor,
    env: &SplitEnv<'_>,
    combined_overrides: Vec<DeltaOverride>,
    pending: Vec<PendingExpansionWindow<'_, M>>,
    deprioritized_expand_targets: &mut BTreeMap<u8, BTreeSet<u32>>,
    batch_label: &str,
    mut make_for_meta: impl FnMut(
        &M,
        WsExpansionBundle,
        BTreeMap<u32, AttributeChoice>,
        f64,
    ) -> CandidateMovePlan,
) -> Result<Vec<CandidateMovePlan>> {
    let mut candidates = Vec::new();
    if combined_overrides.is_empty() {
        return Ok(candidates);
    }
    let window_size = env.opts.max_expansion_candidates_per_set;
    let delta_opts = ws_delta_options();
    let combined_results = sup
        .delta_with_options(&combined_overrides, &delta_opts)
        .with_context(|| format!("{batch_label} Tier A delta batch failed"))?;

    let mut offset = 0usize;
    for entry in pending {
        let slice = &combined_results[offset..offset + entry.first_window_len];
        offset += entry.first_window_len;
        let deprioritized = deprioritized_expand_targets
            .entry(entry.target_ws)
            .or_default();
        let meta = &entry.meta;
        let mut make_plan = |bundle, chosen_attributes, priority_score| {
            make_for_meta(meta, bundle, chosen_attributes, priority_score)
        };
        let first_valid = evaluate_expansion_window_results(
            env,
            &entry.req,
            &entry.bundles[..entry.first_window_len],
            entry.first_chosen_attrs,
            slice,
            deprioritized,
            &mut make_plan,
        )?;
        if !first_valid.is_empty() {
            candidates.extend(first_valid);
        } else if entry.bundles.len() > entry.first_window_len {
            let more = scan_preordered_expansion_windows(
                sup,
                env,
                &entry.req,
                &entry.bundles[entry.first_window_len..],
                window_size,
                deprioritized,
                &mut make_plan,
            )
            .with_context(|| {
                format!("{batch_label} WS{} fallback batch failed", entry.target_ws)
            })?;
            candidates.extend(more);
        }
    }
    Ok(candidates)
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
    if !env.opts.allow_ws_expansion || env.opts.max_expansion_candidates_per_set == 0 {
        return Ok(Vec::new());
    }
    let window_size = env.opts.max_expansion_candidates_per_set;
    let empty_excl = BTreeSet::new();
    let mut pending: Vec<PendingExpansionWindow<'_, u8>> = Vec::new();
    let mut combined_overrides: Vec<DeltaOverride> = Vec::new();

    for &ws in env.combat_sets {
        let avail = available_ws_points_for_set(budget, ws);
        if avail == 0 {
            continue;
        }
        let max_len = avail.min(env.opts.max_branch_size);
        let mut bundles = enumerate_all_ws_expansion_bundles(
            env.graph,
            current_spec,
            grants,
            ws,
            &empty_excl,
            max_len,
        );
        if let Some(blocked) = tier_c_blocked_expand_targets.get(&ws) {
            bundles.retain(|b| !blocked.contains(&b.target_node_id));
        }
        if bundles.is_empty() {
            continue;
        }
        let deprioritized = deprioritized_expand_targets.entry(ws).or_default();
        order_expansion_bundles_for_ws(&mut bundles, Some(deprioritized));

        let req = ExpansionScanRequest {
            spec: current_spec,
            target_ws: ws,
            ws_group: ws_groups[&ws],
            remove_nodes: None,
            base_ws_snap: &current_snapshots[&ws],
            base_snapshots_for_check: current_snapshots.clone(),
            current_snapshots,
            record_all_rejects_as_deprioritized: true,
        };
        let first_len = bundles.len().min(window_size);
        let (overrides, chosen_attrs) =
            build_expansion_window_overrides(env, &req, &bundles[..first_len]);
        combined_overrides.extend(overrides);
        pending.push(PendingExpansionWindow {
            target_ws: ws,
            meta: ws,
            req,
            bundles,
            first_window_len: first_len,
            first_chosen_attrs: chosen_attrs,
        });
    }

    run_batched_expansion_windows(
        sup,
        env,
        combined_overrides,
        pending,
        deprioritized_expand_targets,
        "direct WS expansion",
        |&ws, bundle, chosen_attributes, priority_score| CandidateMovePlan::Expand {
            target_ws: ws,
            bundle,
            chosen_attributes,
            priority_score,
        },
    )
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

    let mut max_needed_len = 0usize;
    let mut caps_by_target: Vec<(u8, usize)> = Vec::new();
    for &target_ws in env.combat_sets {
        let ws_used = ws_used_for_set(budget, target_ws);
        let remaining_ws_cap = budget.weapon_set_cap.saturating_sub(ws_used) as usize;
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
            current_spec,
            grants,
            max_needed_len,
            env.opts.protect_required_in_set0,
        )
    {
        for (target_ws, max_len) in caps_by_target {
            let branches = cache.enumerate_for_ws(
                grants,
                target_ws,
                max_len,
                env.opts.protect_required_in_set0,
            );
            for b in &branches {
                let b_idx = if let Some(&idx) = unique_branch_idx.get(&b.node_ids) {
                    idx
                } else {
                    let idx = unique_branches.len();
                    unique_branch_idx.insert(b.node_ids.clone(), idx);
                    unique_branches.push(b.node_ids.clone());
                    idx
                };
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
        let mut batch_meta: Vec<(usize, u8)> = Vec::with_capacity(needed_pairs.len());
        let mut overrides: Vec<DeltaOverride> = Vec::with_capacity(needed_pairs.len());
        for (b_idx, ws) in needed_pairs {
            batch_meta.push((b_idx, ws));
            overrides.push(DeltaOverride {
                remove_nodes: Some(unique_branches[b_idx].clone()),
                weapon_set: Some(ws),
                main_socket_group: Some(ws_groups[&ws]),
                use_full_dps: Some(false),
                skip_ehp: Some(false),
                ..Default::default()
            });
        }
        let delta_opts = ws_delta_options();
        let results = sup
            .delta_with_options(&overrides, &delta_opts)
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
                current_spec.tree.nodes.contains(&45918),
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
    if !env.opts.allow_ws_expansion
        || env.opts.max_expansion_candidates_per_set == 0
        || clean_branches.is_empty()
    {
        return Ok(Vec::new());
    }

    let window_size = env.opts.max_expansion_candidates_per_set;
    let top_clean = &clean_branches[..clean_branches.len().min(env.opts.max_paired_branches)];
    let excluded_sets: Vec<BTreeSet<u32>> = top_clean
        .iter()
        .map(|cb| cb.branch.node_ids.iter().copied().collect())
        .collect();

    let mut pending: Vec<PendingExpansionWindow<'_, (&CleanBranch, u8)>> = Vec::new();
    let mut combined_overrides: Vec<DeltaOverride> = Vec::new();

    for (cb, excluded_set0) in top_clean.iter().zip(excluded_sets.iter()) {
        let moved_len = non_free_node_count(env.graph, &cb.branch.node_ids);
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
            let mut bundles = enumerate_all_ws_expansion_bundles(
                env.graph,
                current_spec,
                grants,
                other_ws,
                excluded_set0,
                max_len,
            );
            if bundles.is_empty() {
                continue;
            }
            let deprioritized = deprioritized_expand_targets.entry(other_ws).or_default();
            order_expansion_bundles_for_ws(&mut bundles, Some(deprioritized));

            let mut base_snaps_for_check = current_snapshots.clone();
            for &ws in env.active_sets {
                if ws != cb.target_ws && ws != other_ws {
                    base_snaps_for_check.insert(ws, remove_snaps[&(cb.b_idx, ws)].clone());
                }
            }
            let req = ExpansionScanRequest {
                spec: current_spec,
                target_ws: other_ws,
                ws_group: ws_groups[&other_ws],
                remove_nodes: Some(&cb.branch.node_ids),
                base_ws_snap: &remove_snaps[&(cb.b_idx, other_ws)],
                base_snapshots_for_check: base_snaps_for_check,
                current_snapshots,
                record_all_rejects_as_deprioritized: false,
            };
            let first_len = bundles.len().min(window_size);
            let (overrides, chosen_attrs) =
                build_expansion_window_overrides(env, &req, &bundles[..first_len]);
            combined_overrides.extend(overrides);
            pending.push(PendingExpansionWindow {
                target_ws: other_ws,
                meta: (cb, other_ws),
                req,
                bundles,
                first_window_len: first_len,
                first_chosen_attrs: chosen_attrs,
            });
        }
    }

    run_batched_expansion_windows(
        sup,
        env,
        combined_overrides,
        pending,
        deprioritized_expand_targets,
        "paired split",
        |&(cb, other_ws), bundle, chosen_attributes, priority_score| {
            CandidateMovePlan::PairedSplit {
                moved_to_ws: cb.target_ws,
                branch: cb.branch.clone(),
                added_to_ws: other_ws,
                bundle,
                chosen_attributes,
                priority_score,
            }
        },
    )
}
