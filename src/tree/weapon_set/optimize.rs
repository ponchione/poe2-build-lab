use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, bail};

use crate::buildspec::BuildSpec;
use crate::config::WorkspacePaths;
use crate::db::{IndexDb, default_db_path};
use crate::guardrails::pass5_resources::{SustainResource, spec_has_claimed_resource_sustain};
use crate::guardrails::{
    GuardrailsFile, MilestonesFile, OutputKeyRegistry, active_weapon_sets_for_spec,
    primary_skill_group_for_ws,
};
use crate::pob::PobSupervisor;
use crate::tree::{EngineTreeGrants, PassiveGraph, validate_tree_inferred};

use super::budget::{
    available_ws_points_for_set, projected_total_points_after_plan, ws_used_for_set,
};
use super::candidates::{
    BranchRemovalEval, collect_direct_expansion_candidates, collect_paired_split_candidates,
    evaluate_set0_branch_removals,
};
use super::dual_split::collect_dual_split_candidates;
use super::eval::{
    TierCWeaponSetEval, combat_dps_gain_pct, evaluate_tier_c_weapon_sets,
    identify_combat_weapon_sets, reload_spec_into_supervisor, round_metric,
};
use super::types::{CandidateMovePlan, SplitEnv, WeaponSetSplitOptions, WeaponSetSplitReport};
use super::verify::{
    RoundVerifyOutcome, SplitCheckpoint, SplitState, verify_and_accept_round_candidate,
};

/// Evaluates moving Set 0 leaf branches into Weapon Set 1 / 2 (and WS 3 when unlocked) and
/// allocating weapon-set-specialized branches within the per-set cap `Q + C` and strict §6.4
/// connectivity rules, preserving Pass 5 swap EHP / PhysMaxHit / attribute / Spirit safety.
#[allow(clippy::too_many_arguments)]
pub fn optimize_weapon_set_split(
    paths: &WorkspacePaths,
    sup: &mut PobSupervisor,
    graph: &PassiveGraph,
    keys: &OutputKeyRegistry,
    milestones: &MilestonesFile,
    guardrails: &GuardrailsFile,
    base_spec: &BuildSpec,
    opts: &WeaponSetSplitOptions,
) -> Result<WeaponSetSplitReport> {
    let owned_db = IndexDb::open_readonly(&default_db_path(paths)).ok();
    optimize_weapon_set_split_with_db(
        paths,
        sup,
        graph,
        owned_db.as_ref(),
        keys,
        milestones,
        guardrails,
        base_spec,
        opts,
    )
}

/// Same as [`optimize_weapon_set_split`], reusing an already-opened [`IndexDb`] handle instead of
/// reopening `data/poe2.db`.
#[allow(clippy::too_many_arguments)]
pub fn optimize_weapon_set_split_with_db(
    paths: &WorkspacePaths,
    sup: &mut PobSupervisor,
    graph: &PassiveGraph,
    db_opt: Option<&IndexDb>,
    keys: &OutputKeyRegistry,
    milestones: &MilestonesFile,
    guardrails: &GuardrailsFile,
    base_spec: &BuildSpec,
    opts: &WeaponSetSplitOptions,
) -> Result<WeaponSetSplitReport> {
    let effective_milestone = opts
        .milestone
        .as_deref()
        .or_else(|| {
            let m = base_spec.meta.milestone.trim();
            if m.is_empty() { None } else { Some(m) }
        })
        .unwrap_or(&milestones.default_milestone);
    let milestone_profile = milestones.get(effective_milestone)?;
    let milestone_ctx = milestone_profile.to_milestone_context();

    let effective_profile_name = opts
        .profile
        .as_deref()
        .or_else(|| {
            let p = base_spec.meta.profile.trim();
            if p.is_empty() { None } else { Some(p) }
        })
        .unwrap_or(&guardrails.default_profile);
    let profile = guardrails.get(effective_profile_name)?;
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

    let TierCWeaponSetEval {
        snapshots: baseline_snapshots,
        pass5: baseline_pass5,
        pass4_passed: baseline_pass4_passed,
    } = evaluate_tier_c_weapon_sets(
        sup,
        graph,
        keys,
        profile,
        floors,
        db_opt,
        base_spec,
        &milestone_ctx,
        &active_sets,
    )
    .with_context(|| {
        format!(
            "failed baseline Tier C evaluation for weapon-set split (workspace {})",
            paths.root.display()
        )
    })?;

    let baseline_ws_dps: BTreeMap<u8, f64> = baseline_snapshots
        .iter()
        .map(|(&ws, snap)| (ws, snap.combined_dps))
        .collect();

    let mut notes: Vec<String> = Vec::new();
    if active_sets.len() < 2 {
        notes.push(
            "build uses only 1 active weapon set; skipped weapon-set split (no second set to specialize)"
                .to_string(),
        );
        return Ok(WeaponSetSplitReport {
            applied: false,
            profile: effective_profile_name.to_string(),
            milestone: effective_milestone.to_string(),
            active_weapon_sets: active_sets,
            combat_weapon_sets: combat_sets,
            spec: base_spec.clone(),
            tree_legality: initial_legality,
            baseline_pass5: baseline_pass5.clone(),
            final_pass5: baseline_pass5,
            baseline_ws_dps: baseline_ws_dps.clone(),
            final_ws_dps: baseline_ws_dps,
            total_dps_gain_pct: 0.0,
            moves: Vec::new(),
            tier_c_verified: true,
            notes,
        });
    }

    let has_claimed_mana_sustain =
        spec_has_claimed_resource_sustain(base_spec, profile, SustainResource::Mana, db_opt)
            .unwrap_or(false);
    let has_claimed_life_sustain =
        spec_has_claimed_resource_sustain(base_spec, profile, SustainResource::Life, db_opt)
            .unwrap_or(false);

    let starting_total_points = initial_legality.budget.total_points_used;
    let env = SplitEnv {
        graph,
        keys,
        profile,
        floors,
        db: db_opt,
        milestone_ctx: &milestone_ctx,
        active_sets: &active_sets,
        combat_sets: &combat_sets,
        has_claimed_mana_sustain,
        has_claimed_life_sustain,
        opts,
        starting_total_points,
    };

    let checkpoint = SplitCheckpoint {
        spec: base_spec.clone(),
        legality: initial_legality.clone(),
        snapshots: baseline_snapshots.clone(),
        pass5: baseline_pass5.clone(),
        accepted_moves_len: 0,
    };
    let mut state = SplitState {
        spec: base_spec.clone(),
        legality: initial_legality,
        snapshots: baseline_snapshots,
        pass5: baseline_pass5.clone(),
        pass4_passed: baseline_pass4_passed,
        accepted_moves: Vec::new(),
        checkpoint,
        consecutive_dual_splits_without_expand: 0,
    };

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
            let has_spare_ws_or_cap = combat_sets.iter().any(|&ws| {
                available_ws_points_for_set(&state.legality.budget, ws) > 0
                    || state
                        .legality
                        .budget
                        .weapon_set_cap
                        .saturating_sub(ws_used_for_set(&state.legality.budget, ws))
                        > 0
            });
            if !has_spare_ws_or_cap {
                break;
            }
        }
        let grants =
            EngineTreeGrants::infer_from_tree_with_strict(graph, &state.spec, opts.strict_ws_pool);
        let can_refill_later = opts.allow_ws_expansion
            && opts.max_expansion_candidates_per_set > 0
            && round < effective_max_rounds;
        let ws_groups: BTreeMap<u8, usize> = active_sets
            .iter()
            .map(|&ws| (ws, primary_skill_group_for_ws(&state.spec, ws)))
            .collect();

        let mut candidates: Vec<CandidateMovePlan> = collect_direct_expansion_candidates(
            sup,
            &env,
            &state.spec,
            &grants,
            &state.legality.budget,
            &ws_groups,
            &state.snapshots,
            &mut deprioritized_expand_targets,
            &tier_c_blocked_expand_targets,
        )?;

        if candidates.is_empty() {
            let BranchRemovalEval {
                pure_moves,
                clean_branches,
                remove_snaps,
            } = evaluate_set0_branch_removals(
                sup,
                &env,
                &state.spec,
                &grants,
                &state.legality.budget,
                &ws_groups,
                &state.snapshots,
            )?;
            candidates.extend(pure_moves);

            let paired_cands = collect_paired_split_candidates(
                sup,
                &env,
                &state.spec,
                &grants,
                &state.legality.budget,
                &ws_groups,
                &state.snapshots,
                &clean_branches,
                &remove_snaps,
                &mut deprioritized_expand_targets,
            )?;
            candidates.extend(paired_cands);

            if candidates.is_empty() {
                let dual_cands = collect_dual_split_candidates(
                    sup,
                    &env,
                    &state.spec,
                    &state.legality.budget,
                    &ws_groups,
                    &state.snapshots,
                    &clean_branches,
                    &remove_snaps,
                    can_refill_later,
                    state.consecutive_dual_splits_without_expand,
                )?;
                candidates.extend(dual_cands);
            }
        }

        if !can_refill_later {
            candidates.retain(|cand| {
                projected_total_points_after_plan(graph, &state.legality.budget, cand)
                    >= starting_total_points
            });
        }

        if candidates.is_empty() {
            break;
        }

        candidates.sort_by(|a, b| {
            b.priority_score()
                .total_cmp(&a.priority_score())
                .then_with(|| a.tie_break_key().cmp(&b.tie_break_key()))
        });

        match verify_and_accept_round_candidate(
            sup,
            &env,
            &mut state,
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

    let shed_below_start = state.legality.budget.total_points_used < starting_total_points;
    let trailing_unrefilled_dual = state.accepted_moves.len() > state.checkpoint.accepted_moves_len
        && state.legality.budget.total_points_used
            < state.checkpoint.legality.budget.total_points_used
        && combat_dps_gain_pct(&state.checkpoint.snapshots, &state.snapshots, &combat_sets) <= 0.0;
    if shed_below_start || trailing_unrefilled_dual {
        state.spec = state.checkpoint.spec;
        state.legality = state.checkpoint.legality;
        state.snapshots = state.checkpoint.snapshots;
        state.pass5 = state.checkpoint.pass5;
        state
            .accepted_moves
            .truncate(state.checkpoint.accepted_moves_len);
        notes.push(
            "rolled back unrefilled point-shedding weapon-set split moves to preserve passive point budget"
                .to_string(),
        );
        let _ = reload_spec_into_supervisor(sup, &state.spec, &milestone_ctx);
    }

    let final_ws_dps: BTreeMap<u8, f64> = state
        .snapshots
        .iter()
        .map(|(&ws, s)| (ws, s.combined_dps))
        .collect();

    let total_dps_gain_pct = combat_sets
        .iter()
        .map(|ws| {
            let b = baseline_ws_dps.get(ws).copied().unwrap_or(0.0);
            let f = final_ws_dps.get(ws).copied().unwrap_or(0.0);
            if b > 1e-9 {
                ((f - b) / b) * 100.0
            } else if f > 1e-9 {
                100.0
            } else {
                0.0
            }
        })
        .sum::<f64>();

    Ok(WeaponSetSplitReport {
        applied: !state.accepted_moves.is_empty(),
        profile: effective_profile_name.to_string(),
        milestone: effective_milestone.to_string(),
        active_weapon_sets: active_sets,
        combat_weapon_sets: combat_sets,
        spec: state.spec,
        tree_legality: state.legality,
        baseline_pass5,
        final_pass5: state.pass5,
        baseline_ws_dps,
        final_ws_dps,
        total_dps_gain_pct: round_metric(total_dps_gain_pct),
        moves: state.accepted_moves,
        tier_c_verified: true,
        notes,
    })
}
