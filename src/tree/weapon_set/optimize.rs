use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, bail};

use crate::buildspec::BuildSpec;
use crate::db::{IndexDb, default_db_path};
use crate::guardrails::{
    active_weapon_sets_for_spec, primary_skill_group_for_ws, resolve_milestone_name,
    resolve_profile_name,
};
use crate::optimizer::greedy::{spec_has_claimed_life_sustain, spec_has_claimed_mana_sustain};
use crate::optimizer::helpers::round3;
use crate::pob::PobSupervisor;
use crate::tree::{EngineTreeGrants, validate_tree_inferred};

use super::budget::{
    available_ws_points_for_set, projected_total_points_after_plan, ws_used_for_set,
};
use super::candidates::{
    collect_direct_expansion_candidates, collect_paired_split_candidates,
    evaluate_set0_branch_removals,
};
use super::dual_split::collect_dual_split_candidates;
use super::eval::{
    combat_dps_gain_pct, evaluate_tier_c_weapon_sets, identify_combat_weapon_sets,
    reload_spec_into_supervisor,
};
use super::types::{
    CandidateMovePlan, RoundCtx, SplitEnv, WeaponSetSplitOptions, WeaponSetSplitReport,
    WeaponSetSplitResources,
};
use super::verify::{
    EvaluatedTree, RoundVerifyOutcome, SplitState, verify_and_accept_round_candidate,
};

/// Evaluates moving Set 0 leaf branches into Weapon Set 1 / 2 (and WS 3 when unlocked) and
/// allocating weapon-set-specialized branches within the per-set cap `Q + C` and strict §6.4
/// connectivity rules, preserving Pass 5 swap EHP / PhysMaxHit / attribute / Spirit safety.
pub fn optimize_weapon_set_split(
    sup: &mut PobSupervisor,
    res: &WeaponSetSplitResources<'_>,
    base_spec: &BuildSpec,
    opts: &WeaponSetSplitOptions,
) -> Result<WeaponSetSplitReport> {
    let owned_db = if res.db.is_none() {
        IndexDb::open_readonly(&default_db_path(res.paths)).ok()
    } else {
        None
    };
    let db_opt = res.db.or(owned_db.as_ref());
    let graph = res.graph;
    let milestones = res.milestones;
    let effective_milestone = resolve_milestone_name(
        opts.milestone.as_deref(),
        base_spec,
        &milestones.default_milestone,
    );
    let milestone_ctx = milestones.get(effective_milestone)?.to_milestone_context();
    let effective_profile_name = resolve_profile_name(
        opts.profile.as_deref(),
        base_spec,
        &res.guardrails.default_profile,
    );
    let profile = res.guardrails.get(effective_profile_name)?;
    let floors = profile.survivability_for_milestone(effective_milestone)?;

    let (initial_grants, initial_legality) =
        validate_tree_inferred(graph, base_spec, &milestone_ctx, opts.strict_ws_pool);
    if !initial_legality.legal {
        let codes: Vec<&str> = initial_legality
            .violations
            .iter()
            .map(|v| v.code.as_str())
            .collect();
        bail!(
            "cannot run weapon-set split on an illegal input tree (violations: {:?})",
            codes
        );
    }

    let mut active_sets = if opts.target_weapon_sets.is_empty() {
        active_weapon_sets_for_spec(base_spec)
    } else {
        let mut s: BTreeSet<u8> = opts.target_weapon_sets.iter().copied().collect();
        s.extend(active_weapon_sets_for_spec(base_spec));
        s.into_iter().collect()
    };
    active_sets
        .retain(|&ws| (1..=2).contains(&ws) || (ws == 3 && initial_grants.additional_weapon_set));
    if active_sets.is_empty() {
        active_sets.push(1);
    }

    let combat_sets = identify_combat_weapon_sets(base_spec, &active_sets);
    let starting_total_points = initial_legality.budget.total_points_used;
    let env = SplitEnv {
        graph,
        keys: res.keys,
        profile,
        floors,
        db: db_opt,
        milestone_ctx: &milestone_ctx,
        active_sets: &active_sets,
        combat_sets: &combat_sets,
        has_claimed_mana_sustain: spec_has_claimed_mana_sustain(base_spec, profile),
        has_claimed_life_sustain: spec_has_claimed_life_sustain(base_spec, profile),
        opts,
        starting_total_points,
    };

    let baseline = evaluate_tier_c_weapon_sets(sup, &env, base_spec).with_context(|| {
        format!(
            "failed baseline Tier C evaluation for weapon-set split (workspace {})",
            res.paths.root.display()
        )
    })?;
    let baseline_tree = EvaluatedTree {
        spec: base_spec.clone(),
        legality: initial_legality,
        eval: baseline.clone(),
    };
    let mut state = SplitState {
        tree: baseline_tree.clone(),
        accepted_moves: Vec::new(),
        checkpoint: baseline_tree,
        checkpoint_moves_len: 0,
        consecutive_dual_splits_without_expand: 0,
    };
    let mut notes: Vec<String> = Vec::new();
    if active_sets.len() < 2 {
        notes.push(
            "build uses only 1 active weapon set; skipped weapon-set split (no second set to specialize)"
                .to_string(),
        );
    } else {
        run_split_rounds(sup, &env, &mut state, &mut notes)?;
    }

    let total_dps_gain_pct = combat_dps_gain_pct(
        &baseline.snapshots,
        &state.tree.eval.snapshots,
        &combat_sets,
    );
    Ok(WeaponSetSplitReport {
        applied: !state.accepted_moves.is_empty(),
        profile: effective_profile_name.to_string(),
        milestone: effective_milestone.to_string(),
        active_weapon_sets: active_sets,
        combat_weapon_sets: combat_sets,
        baseline_ws_dps: baseline.ws_dps(),
        final_ws_dps: state.tree.eval.ws_dps(),
        spec: state.tree.spec,
        tree_legality: state.tree.legality,
        baseline_pass5: baseline.pass5,
        final_pass5: state.tree.eval.pass5,
        total_dps_gain_pct: round3(total_dps_gain_pct),
        moves: state.accepted_moves,
        tier_c_verified: true,
        notes,
    })
}

/// Accepts the best verified candidate each round until none is left or the round limit is hit,
/// then rolls back trailing moves that only gave up points.
fn run_split_rounds(
    sup: &mut PobSupervisor,
    env: &SplitEnv<'_>,
    state: &mut SplitState,
    notes: &mut Vec<String>,
) -> Result<()> {
    let opts = env.opts;
    let mut deprioritized_expand_targets: BTreeMap<u8, BTreeSet<u32>> = BTreeMap::new();
    let mut tier_c_blocked_expand_targets: BTreeMap<u8, BTreeSet<u32>> = BTreeMap::new();
    let mut tier_c_retried_this_round = false;

    let effective_max_rounds = if opts.max_rounds >= 6 {
        opts.max_rounds.saturating_add(16)
    } else {
        opts.max_rounds
    };

    let mut round = 1usize;
    while round <= effective_max_rounds {
        if round > opts.max_rounds {
            let has_spare_ws_or_cap = env.combat_sets.iter().any(|&ws| {
                available_ws_points_for_set(&state.tree.legality.budget, ws) > 0
                    || state
                        .tree
                        .legality
                        .budget
                        .weapon_set_cap
                        .saturating_sub(ws_used_for_set(&state.tree.legality.budget, ws))
                        > 0
            });
            if !has_spare_ws_or_cap {
                break;
            }
        }
        let grants = EngineTreeGrants::infer_from_tree_with_strict(
            env.graph,
            &state.tree.spec,
            opts.strict_ws_pool,
        );
        let can_refill_later = opts.allow_ws_expansion
            && opts.max_expansion_candidates_per_set > 0
            && round < effective_max_rounds;
        let ws_groups: BTreeMap<u8, usize> = env
            .active_sets
            .iter()
            .map(|&ws| (ws, primary_skill_group_for_ws(&state.tree.spec, ws)))
            .collect();
        let round_ctx = RoundCtx {
            spec: &state.tree.spec,
            grants: &grants,
            budget: &state.tree.legality.budget,
            ws_groups: &ws_groups,
            snapshots: &state.tree.eval.snapshots,
        };

        let mut candidates: Vec<CandidateMovePlan> = collect_direct_expansion_candidates(
            sup,
            env,
            &round_ctx,
            &mut deprioritized_expand_targets,
            &tier_c_blocked_expand_targets,
        )?;

        if candidates.is_empty() {
            let (pure_moves, clean_branches) = evaluate_set0_branch_removals(sup, env, &round_ctx)?;
            candidates = pure_moves;
            candidates.extend(collect_paired_split_candidates(
                sup,
                env,
                &round_ctx,
                &clean_branches,
                &mut deprioritized_expand_targets,
            )?);
            if candidates.is_empty() {
                candidates.extend(collect_dual_split_candidates(
                    sup,
                    env,
                    &round_ctx,
                    &clean_branches,
                    can_refill_later,
                    state.consecutive_dual_splits_without_expand,
                )?);
            }
        }

        if !can_refill_later {
            candidates.retain(|cand| {
                projected_total_points_after_plan(env.graph, &state.tree.legality.budget, cand)
                    >= env.starting_total_points
            });
        }

        if candidates.is_empty() {
            break;
        }

        candidates.sort_by(|a, b| {
            b.priority_score
                .total_cmp(&a.priority_score)
                .then_with(|| a.tie_break_key().cmp(&b.tie_break_key()))
        });

        match verify_and_accept_round_candidate(
            sup,
            env,
            state,
            round,
            can_refill_later,
            candidates,
        ) {
            RoundVerifyOutcome::Accepted => {
                tier_c_blocked_expand_targets.clear();
                tier_c_retried_this_round = false;
                round += 1;
            }
            RoundVerifyOutcome::Rejected { expand_rejects } => {
                if !expand_rejects.is_empty() && !tier_c_retried_this_round {
                    for (ws, target_id) in expand_rejects {
                        tier_c_blocked_expand_targets
                            .entry(ws)
                            .or_default()
                            .insert(target_id);
                        deprioritized_expand_targets
                            .entry(ws)
                            .or_default()
                            .insert(target_id);
                    }
                    tier_c_retried_this_round = true;
                    continue;
                }
                break;
            }
        }
    }

    let points = state.tree.legality.budget.total_points_used;
    let trailing_unrefilled_dual = state.accepted_moves.len() > state.checkpoint_moves_len
        && points < state.checkpoint.legality.budget.total_points_used
        && combat_dps_gain_pct(
            &state.checkpoint.eval.snapshots,
            &state.tree.eval.snapshots,
            env.combat_sets,
        ) <= 0.0;
    if points < env.starting_total_points || trailing_unrefilled_dual {
        state.tree = state.checkpoint.clone();
        state.accepted_moves.truncate(state.checkpoint_moves_len);
        notes.push(
            "rolled back unrefilled point-shedding weapon-set split moves to preserve passive point budget"
                .to_string(),
        );
        let _ = reload_spec_into_supervisor(sup, &state.tree.spec, env.milestone_ctx);
    }
    Ok(())
}
