use std::cmp::Ordering;
use std::time::Instant;

use anyhow::{Context, Result};

use crate::buildspec::{BuildSpec, MilestoneContext, buildspec_to_xml};
use crate::config::WorkspacePaths;
use crate::db::IndexDb;
use crate::eval::{InputFormat, UpstreamPins};
use crate::guardrails::{
    AuditContext, AuditOptions, AuditReport, FindingSeverity, GuardrailProfile, GuardrailsFile,
    MilestoneProfile, MilestonesFile, OutputKeyRegistry, StarterGearProfileFile,
    SurvivabilityFloors, audit_spec_with_eval_and_context, generate_starter_build,
    primary_skill_group_for_ws,
};
use crate::pob::PobSupervisor;
use crate::tree::{PassiveGraph, SteinerBackbone};

use super::attrs::{AttributeSolverConfig, AttributeSolverResult, solve_attributes_joint};
use super::greedy::{
    self, ObjectiveMetrics, boss_scoring_spec, eval_combined_or_minion_dps,
    find_clear_primary_group, measure_clear_primary_none_dps_opt,
};
use super::greedy_fast::spec_matches_boss_scoring;
use super::output_proj::objective_eval_opts;
use super::types::ObjectiveComparison;

const OBJ_EPS: f64 = 1e-9;

pub(super) struct FinalAuditParams<'a> {
    pub paths: &'a WorkspacePaths,
    pub graph: &'a PassiveGraph,
    pub db: &'a IndexDb,
    pub keys: &'a OutputKeyRegistry,
    pub milestones: &'a MilestonesFile,
    pub guardrails: &'a GuardrailsFile,
    pub starter_profiles: &'a StarterGearProfileFile,
    pub milestone_profile: &'a MilestoneProfile,
    pub milestone_ctx: &'a MilestoneContext,
    pub guardrail_profile: &'a GuardrailProfile,
    pub floors: &'a SurvivabilityFloors,
    pub effective_profile_name: &'a str,
    pub effective_milestone: &'a str,
    pub source: &'a str,
    pub input_format: InputFormat,
    pub upstream: &'a UpstreamPins,
    pub strict_ws_pool: bool,
    pub attr_cfg: &'a AttributeSolverConfig,
    pub attr_res: &'a AttributeSolverResult,
    pub backbone: &'a SteinerBackbone,
    pub backbone_spec: &'a BuildSpec,
    pub backbone_metrics: ObjectiveMetrics,
}

pub(super) struct FinalAuditOutcome {
    pub spec: BuildSpec,
    pub starter_attribute_reconciled: bool,
    pub final_audit: AuditReport,
    pub objective: ObjectiveComparison,
    pub audit_passed: bool,
    pub clear_dps_floor_met: bool,
    pub passed: bool,
    pub duration_ms: u64,
}

pub(super) fn run_final_audit_stage(
    params: FinalAuditParams<'_>,
    sup: &mut PobSupervisor,
    mut current_spec: BuildSpec,
    notes: &mut Vec<String>,
) -> Result<FinalAuditOutcome> {
    let t_audit = Instant::now();
    let audit_opts = AuditOptions {
        profile: Some(params.effective_profile_name.to_string()),
        milestone: Some(params.effective_milestone.to_string()),
        strict_ws_pool: params.strict_ws_pool,
        skip_starter_gear: false,
    };
    let audit_ctx = AuditContext {
        upstream: Some(params.upstream),
        export_index: None,
        skip_milestone_db_verify: true,
    };
    let mut audit_out = audit_spec_with_eval_and_context(
        params.paths,
        sup,
        params.graph,
        params.db,
        params.keys,
        params.milestones,
        params.guardrails,
        params.starter_profiles,
        params.source.to_string(),
        params.input_format,
        &current_spec,
        &audit_opts,
        audit_ctx,
    )
    .context("Stage 7 final Tier C audit failed")?;

    let mut starter_attribute_reconciled = false;
    if !audit_out.report.passed
        && params.attr_res.generic_nodes_count > 0
        && starter_failed_on_attributes_only(&audit_out.report)
    {
        let starter_spec_owned = match audit_out.starter_spec.clone() {
            Some(s) => s,
            None => {
                generate_starter_build(
                    &current_spec,
                    params.milestone_profile,
                    params.guardrail_profile,
                    params.starter_profiles,
                    params.db,
                )?
                .starter_spec
            }
        };
        if let Ok(joint) = solve_attributes_joint(
            params.graph,
            &current_spec,
            &starter_spec_owned,
            params.milestone_profile,
            params.guardrail_profile,
            params.keys,
            sup,
            params.attr_cfg,
        ) && joint.accepted
            && let Ok(re_audit_out) = audit_spec_with_eval_and_context(
                params.paths,
                sup,
                params.graph,
                params.db,
                params.keys,
                params.milestones,
                params.guardrails,
                params.starter_profiles,
                params.source.to_string(),
                params.input_format,
                &joint.spec,
                &audit_opts,
                audit_ctx,
            )
        {
            let target_ok_before = audit_target_passes_ok(&audit_out.report);
            let target_ok_after = audit_target_passes_ok(&re_audit_out.report);
            let prev_errors = count_audit_errors(&audit_out.report);
            let new_errors = count_audit_errors(&re_audit_out.report);
            if re_audit_out.report.tree_legality.legal
                && (!target_ok_before || target_ok_after)
                && ((re_audit_out.report.passed && !audit_out.report.passed)
                    || new_errors < prev_errors)
            {
                current_spec = joint.spec;
                audit_out = re_audit_out;
                starter_attribute_reconciled = true;
                notes.push(
                    "jointly reconciled generic attribute assignments so both starter gear (Pass 3) and target gear satisfy requirements"
                        .to_string(),
                );
            }
        }
    }

    let final_audit = audit_out.report;
    let primary_ws = current_spec.character.weapon_set.clamp(1, 3);
    let primary_group = primary_skill_group_for_ws(&current_spec, primary_ws);
    let can_reuse_primary = audit_out
        .headline_spec
        .as_ref()
        .is_some_and(|h| h == &current_spec)
        && spec_matches_boss_scoring(&current_spec)
        && audit_out
            .primary_eval
            .as_ref()
            .is_some_and(|ev| ev.weapon_set == primary_ws && ev.main_socket_group == primary_group)
        && (current_spec.objective.clear_dps_floor <= 0.0
            || (params
                .milestone_ctx
                .enemy_is_boss
                .eq_ignore_ascii_case("None")
                && find_clear_primary_group(&current_spec) == Some((primary_group, primary_ws))));

    let final_metrics = if can_reuse_primary && let Some(ref primary_eval) = audit_out.primary_eval
    {
        let clear_none_dps = if current_spec.objective.clear_dps_floor > 0.0 {
            Some(eval_combined_or_minion_dps(params.keys, primary_eval)?)
        } else {
            None
        };
        let has_claimed_mana =
            greedy::spec_has_claimed_mana_sustain(&current_spec, params.guardrail_profile);
        greedy::evaluate_eval_objective(
            &current_spec,
            params.guardrail_profile,
            params.floors,
            params.keys,
            primary_eval,
            clear_none_dps,
            has_claimed_mana,
        )?
    } else {
        evaluate_spec_tier_c_objective(
            sup,
            &current_spec,
            params.milestone_ctx,
            params.guardrail_profile,
            params.floors,
            params.keys,
        )
        .context("failed to measure final Tier C objective metrics")?
    };
    let duration_ms = t_audit.elapsed().as_millis() as u64;

    let final_points = final_audit.tree_legality.budget.total_points_used;
    let backbone_points = params.backbone.main_point_cost;
    let backbone_metrics = params.backbone_metrics;

    let boss_dps_delta =
        greedy::finite_delta(final_metrics.boss_full_dps, backbone_metrics.boss_full_dps);
    let boss_dps_gain_pct =
        if backbone_metrics.boss_full_dps.abs() > 1e-9 && boss_dps_delta.is_finite() {
            Some((boss_dps_delta / backbone_metrics.boss_full_dps) * 100.0)
        } else {
            None
        };
    let barrier_delta = final_metrics.barrier_violation - backbone_metrics.barrier_violation;
    let clear_dps_floor_met = current_spec.objective.clear_dps_floor <= 0.0
        || final_metrics.clear_primary_dps + 1e-6 >= current_spec.objective.clear_dps_floor;
    let beats_backbone = compare_objective_with_tiebreak(
        &final_metrics,
        &current_spec.tree.nodes,
        &backbone_metrics,
        &params.backbone_spec.tree.nodes,
    ) == Ordering::Greater;

    let passed_target_audit = final_audit.tree_legality.legal
        && !final_audit.engine_unverified
        && final_audit
            .pass1_coverage
            .as_ref()
            .is_some_and(|p| p.passed)
        && final_audit.pass2_config.as_ref().is_some_and(|p| p.passed)
        && final_audit
            .pass4_survivability
            .as_ref()
            .is_some_and(|p| p.passed)
        && final_audit
            .pass5_resources
            .as_ref()
            .is_some_and(|p| p.passed)
        && final_audit
            .pass6_playability
            .as_ref()
            .is_some_and(|p| p.passed);
    let passed_starter_audit = final_audit
        .pass3_starter_gear
        .as_ref()
        .is_some_and(|p| p.passed);
    let audit_passed = final_audit.passed;
    let passed = audit_passed && clear_dps_floor_met;

    let objective = ObjectiveComparison {
        backbone_points,
        final_points,
        backbone_metrics,
        final_metrics,
        boss_dps_delta,
        boss_dps_gain_pct,
        barrier_delta,
        clear_dps_floor_met,
        beats_backbone,
        passed_target_audit,
        passed_starter_audit,
        passed_full_audit: audit_passed,
    };

    Ok(FinalAuditOutcome {
        spec: current_spec,
        starter_attribute_reconciled,
        final_audit,
        objective,
        audit_passed,
        clear_dps_floor_met,
        passed,
        duration_ms,
    })
}

pub(super) fn compare_objective_with_tiebreak(
    a: &ObjectiveMetrics,
    a_nodes: &[u32],
    b: &ObjectiveMetrics,
    b_nodes: &[u32],
) -> Ordering {
    a.feasible
        .cmp(&b.feasible)
        .then_with(|| {
            if !a.feasible && (a.barrier_violation - b.barrier_violation).abs() > OBJ_EPS {
                b.barrier_violation.total_cmp(&a.barrier_violation)
            } else {
                Ordering::Equal
            }
        })
        .then_with(|| {
            if (a.boss_full_dps - b.boss_full_dps).abs() > 1e-3 {
                a.boss_full_dps.total_cmp(&b.boss_full_dps)
            } else {
                Ordering::Equal
            }
        })
        .then_with(|| {
            if (a.total_ehp - b.total_ehp).abs() > 1e-3 {
                a.total_ehp.total_cmp(&b.total_ehp)
            } else {
                Ordering::Equal
            }
        })
        .then_with(|| b_nodes.cmp(a_nodes))
}

fn audit_target_passes_ok(audit: &AuditReport) -> bool {
    !audit.engine_unverified
        && audit.tree_legality.legal
        && audit.pass1_coverage.as_ref().is_some_and(|p| p.passed)
        && audit.pass2_config.as_ref().is_some_and(|p| p.passed)
        && audit.pass4_survivability.as_ref().is_some_and(|p| p.passed)
        && audit.pass5_resources.as_ref().is_some_and(|p| p.passed)
        && audit.pass6_playability.as_ref().is_some_and(|p| p.passed)
}

fn starter_failed_on_attributes_only(audit: &AuditReport) -> bool {
    if audit.engine_unverified || !audit.tree_legality.legal {
        return false;
    }
    let target_passes_ok = audit.pass1_coverage.as_ref().is_some_and(|p| p.passed)
        && audit.pass2_config.as_ref().is_some_and(|p| p.passed)
        && audit.pass4_survivability.as_ref().is_some_and(|p| p.passed)
        && audit.pass5_resources.as_ref().is_some_and(|p| p.passed)
        && audit.pass6_playability.as_ref().is_some_and(|p| p.passed);
    if !target_passes_ok {
        return false;
    }
    let Some(p3) = audit.pass3_starter_gear.as_ref() else {
        return false;
    };
    if p3.passed {
        return false;
    }
    p3.resources.as_ref().is_some_and(|r| {
        r.findings.iter().any(|f| {
            f.severity == FindingSeverity::Error
                && (f.code == "UNMET_ATTRIBUTE_REQUIREMENT" || f.code == "POB_REQUIREMENT_WARNING")
        })
    })
}

fn count_audit_errors(audit: &AuditReport) -> usize {
    audit
        .findings
        .iter()
        .filter(|f| f.severity == FindingSeverity::Error)
        .count()
}

fn evaluate_spec_tier_c_objective(
    sup: &mut PobSupervisor,
    spec: &BuildSpec,
    milestone_ctx: &MilestoneContext,
    profile: &GuardrailProfile,
    floors: &SurvivabilityFloors,
    keys: &OutputKeyRegistry,
) -> Result<ObjectiveMetrics> {
    let boss_spec = boss_scoring_spec(spec);
    let xml = buildspec_to_xml(&boss_spec, milestone_ctx)
        .context("failed to render boss-scoring XML for Tier C objective evaluation")?;
    sup.ensure_loaded_xml(&xml)
        .context("failed to load boss-scoring XML for Tier C objective evaluation")?;

    let primary_ws = boss_spec.character.weapon_set.clamp(1, 3);
    let primary_group = primary_skill_group_for_ws(&boss_spec, primary_ws);
    let eval_out = sup
        .eval_with_options(
            Some(primary_ws),
            Some(primary_group),
            &objective_eval_opts(false, true),
        )
        .context("failed to evaluate boss-scoring view in PoB2")?;

    let clear_none_dps = if spec.objective.clear_dps_floor > 0.0 {
        measure_clear_primary_none_dps_opt(
            sup,
            &boss_spec,
            milestone_ctx,
            keys,
            false,
            Some(&eval_out),
        )?
        .map(|(none_dps, _)| none_dps)
    } else {
        None
    };

    let has_claimed_mana = greedy::spec_has_claimed_mana_sustain(&boss_spec, profile);
    greedy::evaluate_eval_objective(
        &boss_spec,
        profile,
        floors,
        keys,
        &eval_out,
        clear_none_dps,
        has_claimed_mana,
    )
}
