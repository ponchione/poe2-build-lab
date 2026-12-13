use std::collections::BTreeMap;

use crate::buildspec::BuildSpec;
use crate::guardrails::Pass5ResourcesReport;
use crate::pob::PobSupervisor;
use crate::tree::{EngineTreeGrants, PassiveGraph, TreeValidationReport, validate_tree};

use super::budget::{add_bundle_to_ws, move_nodes_set0_to_ws};
use super::eval::{
    TierCWeaponSetEval, check_pass5_snapshots, combat_dps_gain_pct, evaluate_tier_c_weapon_sets,
    no_combat_set_regressed, reload_spec_into_supervisor, round_metric,
};
use super::snapshot::WsSnapshot;
use super::types::{CandidateMovePlan, SplitEnv, WeaponSetMoveKind, WeaponSetSplitMove};

pub(super) struct SplitCheckpoint {
    pub(super) spec: BuildSpec,
    pub(super) legality: TreeValidationReport,
    pub(super) snapshots: BTreeMap<u8, WsSnapshot>,
    pub(super) pass5: Pass5ResourcesReport,
    pub(super) accepted_moves_len: usize,
}

pub(super) struct SplitState {
    pub(super) spec: BuildSpec,
    pub(super) legality: TreeValidationReport,
    pub(super) snapshots: BTreeMap<u8, WsSnapshot>,
    pub(super) pass5: Pass5ResourcesReport,
    pub(super) pass4_passed: BTreeMap<u8, bool>,
    pub(super) accepted_moves: Vec<WeaponSetSplitMove>,
    pub(super) checkpoint: SplitCheckpoint,
    pub(super) consecutive_dual_splits_without_expand: usize,
}

pub(super) enum RoundVerifyOutcome {
    Accepted,
    Rejected { expand_rejects: Vec<(u8, u32)> },
}

struct AppliedCandidateSpec {
    trial_spec: BuildSpec,
    moved_to_ws: Option<u8>,
    moved_nodes: Vec<u32>,
    sec_ws: Option<u8>,
    sec_nodes: Vec<u32>,
    added_to_ws: Option<u8>,
    added_nodes: Vec<u32>,
}

fn apply_candidate_to_spec(
    current_spec: &BuildSpec,
    graph: &PassiveGraph,
    current_snapshots: &BTreeMap<u8, WsSnapshot>,
    cand: &CandidateMovePlan,
) -> AppliedCandidateSpec {
    let mut trial_spec = current_spec.clone();
    match cand {
        CandidateMovePlan::Expand {
            target_ws,
            bundle,
            chosen_attributes,
            ..
        } => {
            add_bundle_to_ws(
                &mut trial_spec,
                graph,
                *target_ws,
                bundle,
                chosen_attributes,
                &current_snapshots[target_ws],
            );
            AppliedCandidateSpec {
                trial_spec,
                moved_to_ws: None,
                moved_nodes: Vec::new(),
                sec_ws: None,
                sec_nodes: Vec::new(),
                added_to_ws: Some(*target_ws),
                added_nodes: bundle.node_ids.clone(),
            }
        }
        CandidateMovePlan::PureMove {
            target_ws, branch, ..
        } => {
            move_nodes_set0_to_ws(&mut trial_spec, &branch.node_ids, *target_ws);
            AppliedCandidateSpec {
                trial_spec,
                moved_to_ws: Some(*target_ws),
                moved_nodes: branch.node_ids.clone(),
                sec_ws: None,
                sec_nodes: Vec::new(),
                added_to_ws: None,
                added_nodes: Vec::new(),
            }
        }
        CandidateMovePlan::PairedSplit {
            moved_to_ws,
            branch,
            added_to_ws,
            bundle,
            chosen_attributes,
            ..
        } => {
            move_nodes_set0_to_ws(&mut trial_spec, &branch.node_ids, *moved_to_ws);
            add_bundle_to_ws(
                &mut trial_spec,
                graph,
                *added_to_ws,
                bundle,
                chosen_attributes,
                &current_snapshots[added_to_ws],
            );
            AppliedCandidateSpec {
                trial_spec,
                moved_to_ws: Some(*moved_to_ws),
                moved_nodes: branch.node_ids.clone(),
                sec_ws: None,
                sec_nodes: Vec::new(),
                added_to_ws: Some(*added_to_ws),
                added_nodes: bundle.node_ids.clone(),
            }
        }
        CandidateMovePlan::DualSplit {
            ws_a,
            branch_a,
            ws_b,
            branch_b,
            ..
        } => {
            move_nodes_set0_to_ws(&mut trial_spec, &branch_a.node_ids, *ws_a);
            move_nodes_set0_to_ws(&mut trial_spec, &branch_b.node_ids, *ws_b);
            AppliedCandidateSpec {
                trial_spec,
                moved_to_ws: Some(*ws_a),
                moved_nodes: branch_a.node_ids.clone(),
                sec_ws: Some(*ws_b),
                sec_nodes: branch_b.node_ids.clone(),
                added_to_ws: None,
                added_nodes: Vec::new(),
            }
        }
    }
}

pub(super) fn verify_and_accept_round_candidate(
    sup: &mut PobSupervisor,
    env: &SplitEnv<'_>,
    state: &mut SplitState,
    round: usize,
    can_refill_later: bool,
    candidates: Vec<CandidateMovePlan>,
) -> RoundVerifyOutcome {
    let mut tried_tier_c_expand_rejects: Vec<(u8, u32)> = Vec::new();

    for cand in candidates.into_iter().take(6) {
        let expand_key = match &cand {
            CandidateMovePlan::Expand {
                target_ws, bundle, ..
            } => Some((*target_ws, bundle.target_node_id)),
            _ => None,
        };
        let applied = apply_candidate_to_spec(&state.spec, env.graph, &state.snapshots, &cand);

        let trial_grants = EngineTreeGrants::infer_from_tree_with_strict(
            env.graph,
            &applied.trial_spec,
            env.opts.strict_ws_pool,
        );
        let trial_legality = validate_tree(
            env.graph,
            &applied.trial_spec,
            env.milestone_ctx,
            &trial_grants,
        );
        if !trial_legality.legal
            || (!can_refill_later
                && trial_legality.budget.total_points_used < env.starting_total_points)
        {
            if let Some(ek) = expand_key {
                tried_tier_c_expand_rejects.push(ek);
            }
            continue;
        }

        let tier_c_res = evaluate_tier_c_weapon_sets(
            sup,
            env.graph,
            env.keys,
            env.profile,
            env.floors,
            env.db,
            &applied.trial_spec,
            env.milestone_ctx,
            env.active_sets,
        );
        let Ok(TierCWeaponSetEval {
            snapshots: new_snaps,
            pass5: new_pass5,
            pass4_passed: new_pass4_passed,
        }) = tier_c_res
        else {
            let _ = reload_spec_into_supervisor(sup, &state.spec, env.milestone_ctx);
            if let Some(ek) = expand_key {
                tried_tier_c_expand_rejects.push(ek);
            }
            continue;
        };

        let swap_check = check_pass5_snapshots(
            &new_snaps,
            &state.snapshots,
            env.has_claimed_mana_sustain,
            env.has_claimed_life_sustain,
            env.profile,
            env.floors,
        );
        let pass4_regressed = env.active_sets.iter().any(|ws| {
            state.pass4_passed.get(ws) == Some(&true) && new_pass4_passed.get(ws) == Some(&false)
        });
        if !swap_check.safe || (state.pass5.passed && !new_pass5.passed) || pass4_regressed {
            let _ = reload_spec_into_supervisor(sup, &state.spec, env.milestone_ctx);
            if let Some(ek) = expand_key {
                tried_tier_c_expand_rejects.push(ek);
            }
            continue;
        }

        let actual_gain_pct = combat_dps_gain_pct(&state.snapshots, &new_snaps, env.combat_sets);
        let is_dual = matches!(cand, CandidateMovePlan::DualSplit { .. });
        let gain_ok = if is_dual {
            actual_gain_pct >= -0.05
        } else {
            actual_gain_pct >= env.opts.min_dps_gain_pct
                && no_combat_set_regressed(&state.snapshots, &new_snaps, env.combat_sets, 0.5)
        };
        if !gain_ok {
            let _ = reload_spec_into_supervisor(sup, &state.spec, env.milestone_ctx);
            if let Some(ek) = expand_key {
                tried_tier_c_expand_rejects.push(ek);
            }
            continue;
        }

        let ws_dps_before: BTreeMap<u8, f64> = state
            .snapshots
            .iter()
            .map(|(&ws, s)| (ws, s.combined_dps))
            .collect();
        let ws_dps_after: BTreeMap<u8, f64> = new_snaps
            .iter()
            .map(|(&ws, s)| (ws, s.combined_dps))
            .collect();

        let kind = match cand {
            CandidateMovePlan::Expand { .. } => WeaponSetMoveKind::ExpandWeaponSet,
            CandidateMovePlan::PureMove { .. } => WeaponSetMoveKind::MoveBranchToWeaponSet,
            CandidateMovePlan::PairedSplit { .. } => WeaponSetMoveKind::SplitAndExpand,
            CandidateMovePlan::DualSplit { .. } => WeaponSetMoveKind::DualBranchSplit,
        };

        state.accepted_moves.push(WeaponSetSplitMove {
            round,
            kind,
            moved_to_ws: applied.moved_to_ws,
            moved_nodes: applied.moved_nodes,
            secondary_moved_to_ws: applied.sec_ws,
            secondary_moved_nodes: applied.sec_nodes,
            added_to_ws: applied.added_to_ws,
            added_nodes: applied.added_nodes,
            ws_dps_before,
            ws_dps_after,
            net_dps_gain_pct: round_metric(actual_gain_pct),
            swap_ehp_drop_pct_after: round_metric(new_pass5.max_ehp_swap_drop_pct),
            swap_phys_max_hit_drop_pct_after: round_metric(
                new_pass5.max_phys_max_hit_swap_drop_pct,
            ),
        });

        state.spec = applied.trial_spec;
        state.legality = trial_legality;
        state.snapshots = new_snaps;
        state.pass5 = new_pass5;
        state.pass4_passed = new_pass4_passed;

        match kind {
            WeaponSetMoveKind::ExpandWeaponSet | WeaponSetMoveKind::SplitAndExpand => {
                state.consecutive_dual_splits_without_expand = 0;
            }
            WeaponSetMoveKind::DualBranchSplit => {
                state.consecutive_dual_splits_without_expand += 1;
            }
            WeaponSetMoveKind::MoveBranchToWeaponSet => {}
        }

        let total_ok_vs_start =
            state.legality.budget.total_points_used >= env.starting_total_points;
        let dps_vs_ckpt = combat_dps_gain_pct(
            &state.checkpoint.snapshots,
            &state.snapshots,
            env.combat_sets,
        );
        let no_shed_vs_ckpt = state.legality.budget.total_points_used
            >= state.checkpoint.legality.budget.total_points_used;
        if total_ok_vs_start && ((no_shed_vs_ckpt && dps_vs_ckpt >= -1e-6) || dps_vs_ckpt > 0.0) {
            state.checkpoint = SplitCheckpoint {
                spec: state.spec.clone(),
                legality: state.legality.clone(),
                snapshots: state.snapshots.clone(),
                pass5: state.pass5.clone(),
                accepted_moves_len: state.accepted_moves.len(),
            };
        }
        return RoundVerifyOutcome::Accepted;
    }

    RoundVerifyOutcome::Rejected {
        expand_rejects: tried_tier_c_expand_rejects,
    }
}
