use crate::buildspec::BuildSpec;
use crate::optimizer::helpers::round3;
use crate::pob::PobSupervisor;
use crate::tree::{TreeValidationReport, validate_tree_inferred};

use super::budget::{add_expansion_to_ws, move_nodes_set0_to_ws};
use super::eval::{
    TierCWeaponSetEval, check_pass5_snapshots, combat_dps_gain_pct, evaluate_tier_c_weapon_sets,
    no_combat_set_regressed, reload_spec_into_supervisor,
};
use super::types::{CandidateMovePlan, SplitEnv, WeaponSetMoveKind, WeaponSetSplitMove};

/// A tree together with its legality report and Tier C evaluation.
#[derive(Clone)]
pub(super) struct EvaluatedTree {
    pub(super) spec: BuildSpec,
    pub(super) legality: TreeValidationReport,
    pub(super) eval: TierCWeaponSetEval,
}

pub(super) struct SplitState {
    pub(super) tree: EvaluatedTree,
    pub(super) accepted_moves: Vec<WeaponSetSplitMove>,
    /// Last tree that did not lose points or DPS, and how many moves led to it.
    pub(super) checkpoint: EvaluatedTree,
    pub(super) checkpoint_moves_len: usize,
    pub(super) consecutive_dual_splits_without_expand: usize,
}

pub(super) enum RoundVerifyOutcome {
    Accepted,
    Rejected { expand_rejects: Vec<(u8, u32)> },
}

pub(super) fn verify_and_accept_round_candidate(
    sup: &mut PobSupervisor,
    env: &SplitEnv<'_>,
    state: &mut SplitState,
    round: usize,
    can_refill_later: bool,
    candidates: Vec<CandidateMovePlan>,
) -> RoundVerifyOutcome {
    let mut expand_rejects: Vec<(u8, u32)> = Vec::new();
    let mut worker_dirty = false;

    for cand in candidates.into_iter().take(6) {
        if let Some((next, gain_pct)) = verify_candidate(
            sup,
            env,
            &state.tree,
            can_refill_later,
            &cand,
            &mut worker_dirty,
        ) {
            accept_candidate(env, state, round, cand, next, gain_pct);
            return RoundVerifyOutcome::Accepted;
        }
        if cand.kind == WeaponSetMoveKind::ExpandWeaponSet
            && let Some(e) = &cand.expansion
        {
            expand_rejects.push((e.target_ws, e.bundle.target_node_id));
        }
    }

    if worker_dirty {
        let _ = reload_spec_into_supervisor(sup, &state.tree.spec, env.milestone_ctx);
    }
    RoundVerifyOutcome::Rejected { expand_rejects }
}

/// The tree after `cand` and its DPS gain in percent, or `None` when a check rejects it. Sets
/// `worker_dirty` once the trial tree is loaded.
fn verify_candidate(
    sup: &mut PobSupervisor,
    env: &SplitEnv<'_>,
    current: &EvaluatedTree,
    can_refill_later: bool,
    cand: &CandidateMovePlan,
    worker_dirty: &mut bool,
) -> Option<(EvaluatedTree, f64)> {
    let mut spec = current.spec.clone();
    for (ws, node_ids) in &cand.moves {
        move_nodes_set0_to_ws(&mut spec, node_ids, *ws);
    }
    if let Some(expansion) = &cand.expansion {
        add_expansion_to_ws(&mut spec, expansion);
    }

    let (_, legality) =
        validate_tree_inferred(env.graph, &spec, env.milestone_ctx, env.opts.strict_ws_pool);
    if !legality.legal
        || (!can_refill_later && legality.budget.total_points_used < env.starting_total_points)
    {
        return None;
    }

    *worker_dirty = true;
    let eval = evaluate_tier_c_weapon_sets(sup, env, &spec).ok()?;
    let has_mom = spec.tree.nodes.contains(&45918);
    let before = &current.eval;
    let pass4_regressed = env.active_sets.iter().any(|ws| {
        before.pass4_passed.get(ws) == Some(&true) && eval.pass4_passed.get(ws) == Some(&false)
    });
    if !check_pass5_snapshots(&eval.snapshots, &before.snapshots, env, has_mom)
        || (before.pass5.passed && !eval.pass5.passed)
        || pass4_regressed
    {
        return None;
    }

    let gain_pct = combat_dps_gain_pct(&before.snapshots, &eval.snapshots, env.combat_sets);
    let gain_ok = if cand.kind == WeaponSetMoveKind::DualBranchSplit {
        gain_pct >= -0.05
    } else {
        gain_pct >= env.opts.min_dps_gain_pct
            && no_combat_set_regressed(&before.snapshots, &eval.snapshots, env.combat_sets, 0.5)
    };
    let next = EvaluatedTree {
        spec,
        legality,
        eval,
    };
    gain_ok.then_some((next, gain_pct))
}

fn accept_candidate(
    env: &SplitEnv<'_>,
    state: &mut SplitState,
    round: usize,
    cand: CandidateMovePlan,
    next: EvaluatedTree,
    gain_pct: f64,
) {
    let kind = cand.kind;
    let mut moves = cand.moves.into_iter();
    let (moved_to_ws, moved_nodes) = moves.next().unzip();
    let (secondary_moved_to_ws, secondary_moved_nodes) = moves.next().unzip();
    let (added_to_ws, added_nodes) = cand
        .expansion
        .map(|e| (e.target_ws, e.bundle.node_ids))
        .unzip();
    state.accepted_moves.push(WeaponSetSplitMove {
        round,
        kind,
        moved_to_ws,
        moved_nodes: moved_nodes.unwrap_or_default(),
        secondary_moved_to_ws,
        secondary_moved_nodes: secondary_moved_nodes.unwrap_or_default(),
        added_to_ws,
        added_nodes: added_nodes.unwrap_or_default(),
        ws_dps_before: state.tree.eval.ws_dps(),
        ws_dps_after: next.eval.ws_dps(),
        net_dps_gain_pct: round3(gain_pct),
        swap_ehp_drop_pct_after: round3(next.eval.pass5.max_ehp_swap_drop_pct),
        swap_phys_max_hit_drop_pct_after: round3(next.eval.pass5.max_phys_max_hit_swap_drop_pct),
    });
    state.tree = next;

    match kind {
        WeaponSetMoveKind::ExpandWeaponSet | WeaponSetMoveKind::SplitAndExpand => {
            state.consecutive_dual_splits_without_expand = 0;
        }
        WeaponSetMoveKind::DualBranchSplit => {
            state.consecutive_dual_splits_without_expand += 1;
        }
        WeaponSetMoveKind::MoveBranchToWeaponSet => {}
    }

    let points = state.tree.legality.budget.total_points_used;
    let dps_vs_ckpt = combat_dps_gain_pct(
        &state.checkpoint.eval.snapshots,
        &state.tree.eval.snapshots,
        env.combat_sets,
    );
    let no_shed_vs_ckpt = points >= state.checkpoint.legality.budget.total_points_used;
    if points >= env.starting_total_points
        && ((no_shed_vs_ckpt && dps_vs_ckpt >= -1e-6) || dps_vs_ckpt > 0.0)
    {
        state.checkpoint = state.tree.clone();
        state.checkpoint_moves_len = state.accepted_moves.len();
    }
}
