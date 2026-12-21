use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use crate::buildspec::BuildSpec;
use crate::config::WorkspacePaths;
use crate::eval::InputFormat;
use crate::guardrails::AuditResources;
use crate::pob::PobSupervisor;

use super::anoint::{apply_anoint_line_to_item_raw, propose_anoints};
use super::finalize::{FinalAuditParams, run_final_audit_stage};
use super::helpers::{
    OptimizerWorkspace, resolve_milestone_name, resolve_profile_name, validate_exploration_noise,
    with_booted_supervisor, write_optional_outputs,
};
use super::provenance::{AnointPick, RunAudit, RunTool};
use super::provenance_build::{ProvenanceInputs, build_pick_provenance, provenance_run};
use super::run_status::{description_with_status, run_status_line};
use super::staged_attrs::{
    StagedAttrRepairParams, format_staged_repair_note, repair_staged_attributes,
    staged_audits_need_attr_repair,
};
use super::staged_audit::{StagedAuditParams, audit_staged_milestones, staged_status_clause};
use super::stages::{TreeStagesConfig, TreeStagesOutcome, run_tree_pipeline_stages};
use super::types::{OptimizeOptions, OptimizeReport};

/// Runs the complete Milestone 5 pipeline using an existing [`PobSupervisor`]:
/// Ascendancy -> Steiner backbone -> Greedy fill -> Attribute assignment -> Weapon-set split
/// -> Anoint proposal -> Tier C full audit (starter + target gear) & objective verification.
pub fn optimize_spec_with_supervisor(
    sup: &mut PobSupervisor,
    res: AuditResources<'_>,
    source: String,
    input_format: InputFormat,
    base_spec: &BuildSpec,
    opts: &OptimizeOptions,
) -> Result<OptimizeReport> {
    let effective_milestone = resolve_milestone_name(
        opts.milestone.as_deref(),
        base_spec,
        &res.milestones.default_milestone,
    );
    let effective_profile_name = resolve_profile_name(
        opts.profile.as_deref(),
        base_spec,
        &res.guardrails.default_profile,
    );
    let guardrail_profile = res.guardrails.get(effective_profile_name)?;
    let floors = guardrail_profile.survivability_for_milestone(effective_milestone)?;

    let cfg = TreeStagesConfig::from_optimize_options(opts);
    let completed = match run_tree_pipeline_stages(sup, res, base_spec, &cfg)? {
        TreeStagesOutcome::Aborted(aborted) => {
            let aborted = *aborted;
            return Ok(OptimizeReport {
                passed: false,
                audit_passed: false,
                clear_dps_floor_met: false,
                engine_unverified: true,
                aborted_reason: Some(aborted.aborted_reason),
                input: source,
                input_format,
                profile: aborted.header.effective_profile_name,
                milestone: aborted.header.effective_milestone,
                seed: opts.seed,
                upstream: aborted.header.upstream,
                worker: aborted.header.worker_hello,
                preflight_pass1: Some(aborted.header.preflight_pass1),
                ascendancy: None,
                backbone: None,
                greedy_fill: None,
                attributes: None,
                attr_prune: None,
                weapon_set_split: None,
                anoint: None,
                starter_attribute_reconciled: false,
                final_audit: None,
                staged_audits: Vec::new(),
                staged_attribute_flips: Vec::new(),
                objective: None,
                spec: aborted.preflight_spec,
                tree_legality: aborted.tree_legality,
                provenance: None,
                written_spec_path: None,
                timings_ms: aborted.header.timings,
                notes: aborted.header.notes,
            });
        }
        TreeStagesOutcome::Completed(c) => *c,
    };

    let milestone_profile = res.milestones.get(&completed.header.effective_milestone)?;
    let milestone_ctx = milestone_profile.to_milestone_context();
    let mut run = provenance_run(
        RunTool::Optimize,
        &source,
        &completed.header,
        &cfg,
        opts.apply_top_anoint,
    );
    let mut timings = completed.header.timings;
    let mut notes = completed.header.notes;
    let mut current_spec = completed.spec;
    let fill = completed
        .greedy_fill
        .expect("greedy_fill always runs in optimize pipeline");
    let attr_res = completed
        .attributes
        .expect("solve_attributes always runs in optimize pipeline");
    let backbone_metrics = fill.initial_metrics.clone();

    let mut applied_anoint: Option<AnointPick> = None;
    let anoint_res = if opts.skip_anoint {
        notes.push("skipped Stage 6 anoint proposal by request".to_string());
        None
    } else {
        let t_anoint = Instant::now();
        let mut a_opts = opts.anoint_options.clone();
        a_opts.milestone = Some(completed.header.effective_milestone.clone());
        a_opts.restore_base_after_tier_c = false;
        let report = propose_anoints(
            sup,
            res.db,
            res.keys,
            res.milestones,
            &current_spec,
            &a_opts,
        )
        .context("Stage 6 anoint proposal failed")?;
        if opts.apply_top_anoint
            && let Some(top) = report.recommendations.first()
            && report
                .top_tier_c_verification
                .as_ref()
                .is_some_and(|v| v.verified)
            && let Some(amulet) = current_spec
                .items
                .iter_mut()
                .find(|it| it.slot.as_deref() == Some("Amulet"))
        {
            amulet.raw = apply_anoint_line_to_item_raw(&amulet.raw, &top.name);
            applied_anoint = Some(AnointPick::from_recommendation(top));
            notes.push(format!(
                "applied Tier-C-verified #1 anoint '{}' ({}) to equipped Amulet",
                top.name, top.node_id
            ));
        }
        timings.anoint_ms = t_anoint.elapsed().as_millis() as u64;
        Some(report)
    };

    let mut audit_outcome = run_final_audit_stage(
        FinalAuditParams {
            res,
            milestone_profile,
            milestone_ctx: &milestone_ctx,
            guardrail_profile,
            floors,
            effective_profile_name: &completed.header.effective_profile_name,
            effective_milestone: &completed.header.effective_milestone,
            source: &source,
            input_format,
            upstream: &completed.header.upstream,
            strict_ws_pool: opts.strict_ws_pool,
            attr_cfg: &completed.attr_cfg,
            attr_res: &attr_res,
            backbone: &completed.backbone,
            backbone_spec: &completed.backbone_spec,
            backbone_metrics: backbone_metrics.clone(),
        },
        sup,
        current_spec,
        &mut notes,
    )?;
    timings.final_audit_ms = audit_outcome.duration_ms;
    run.audit = Some(RunAudit::from_final(&audit_outcome));
    run.anoint = applied_anoint;
    current_spec = audit_outcome.spec.clone();
    let staged_params = StagedAuditParams {
        res,
        source: &source,
        input_format,
        profile: &completed.header.effective_profile_name,
        target_milestone: &completed.header.effective_milestone,
        strict_ws_pool: opts.strict_ws_pool,
        upstream: &completed.header.upstream,
    };
    let t_staged = Instant::now();
    let mut staged_notes = Vec::new();
    let mut staged_audits =
        audit_staged_milestones(sup, &staged_params, &current_spec, &mut staged_notes)
            .context("Stage 7b staged milestone audits failed")?;
    timings.staged_audits_ms = t_staged.elapsed().as_millis() as u64;

    let mut staged_attribute_flips = Vec::new();
    if staged_audits_need_attr_repair(&staged_audits) {
        let t_repair = Instant::now();
        let repair = repair_staged_attributes(
            sup,
            &StagedAttrRepairParams {
                res,
                source: &source,
                input_format,
                profile: &completed.header.effective_profile_name,
                target_milestone: &completed.header.effective_milestone,
                strict_ws_pool: opts.strict_ws_pool,
                upstream: &completed.header.upstream,
                kept_attribute_nodes: &completed.attr_cfg.kept_attribute_nodes,
            },
            &current_spec,
            &audit_outcome.final_audit,
            audit_outcome.clear_dps_floor_met,
        )
        .context("Stage 7c staged attribute repair failed")?;
        timings.staged_attrs_ms = t_repair.elapsed().as_millis() as u64;
        if !repair.flips.is_empty() {
            let before_metrics = audit_outcome.objective.final_metrics.clone();
            let prev_reconciled = audit_outcome.starter_attribute_reconciled;
            staged_attribute_flips = repair.flips;
            audit_outcome = run_final_audit_stage(
                FinalAuditParams {
                    res,
                    milestone_profile,
                    milestone_ctx: &milestone_ctx,
                    guardrail_profile,
                    floors,
                    effective_profile_name: &completed.header.effective_profile_name,
                    effective_milestone: &completed.header.effective_milestone,
                    source: &source,
                    input_format,
                    upstream: &completed.header.upstream,
                    strict_ws_pool: opts.strict_ws_pool,
                    attr_cfg: &completed.attr_cfg,
                    attr_res: &attr_res,
                    backbone: &completed.backbone,
                    backbone_spec: &completed.backbone_spec,
                    backbone_metrics,
                },
                sup,
                repair.spec,
                &mut notes,
            )?;
            audit_outcome.starter_attribute_reconciled |= prev_reconciled;
            timings.final_audit_ms += audit_outcome.duration_ms;
            run.audit = Some(RunAudit::from_final(&audit_outcome));
            current_spec = audit_outcome.spec;
            notes.push(format_staged_repair_note(
                &staged_attribute_flips,
                &completed.header.effective_milestone,
                &before_metrics,
                &audit_outcome.objective.final_metrics,
            ));
            let t_staged2 = Instant::now();
            staged_notes.clear();
            staged_audits =
                audit_staged_milestones(sup, &staged_params, &current_spec, &mut staged_notes)
                    .context("Stage 7b staged milestone re-audit failed")?;
            timings.staged_audits_ms += t_staged2.elapsed().as_millis() as u64;
        }
    }
    notes.extend(staged_notes);
    if let Some(clause) = staged_status_clause(&staged_audits) {
        notes.push(clause);
    }
    run.staged = staged_audits.clone();
    run.staged_attribute_flips = staged_attribute_flips.clone();
    current_spec.meta.description = Some(description_with_status(
        current_spec.meta.description.as_deref(),
        &run_status_line(&run),
    ));
    let tree_legality = audit_outcome.final_audit.tree_legality.clone();

    let provenance = build_pick_provenance(ProvenanceInputs {
        graph: res.graph,
        run,
        base_spec,
        extra_required: &opts.extra_required,
        ascendancy: &completed.ascendancy,
        backbone: &completed.backbone,
        greedy_fill: Some(&fill),
        attributes: Some(&attr_res),
        attr_prune: completed.attr_prune.as_ref(),
        weapon_set_split: completed.weapon_set_split.as_ref(),
        final_spec: &current_spec,
        strict_ws_pool: opts.strict_ws_pool,
    });

    let written_spec_path = write_optional_outputs(
        &current_spec,
        Some(&provenance),
        opts.out_spec_path.as_deref(),
    )?;
    timings.total_ms = completed.header.total_started.elapsed().as_millis() as u64;

    Ok(OptimizeReport {
        passed: audit_outcome.passed,
        audit_passed: audit_outcome.audit_passed,
        clear_dps_floor_met: audit_outcome.clear_dps_floor_met,
        engine_unverified: audit_outcome.final_audit.engine_unverified,
        aborted_reason: None,
        input: source,
        input_format,
        profile: completed.header.effective_profile_name,
        milestone: completed.header.effective_milestone,
        seed: opts.seed,
        upstream: completed.header.upstream,
        worker: completed.header.worker_hello,
        preflight_pass1: Some(completed.header.preflight_pass1),
        ascendancy: Some(completed.ascendancy),
        backbone: Some(completed.backbone),
        greedy_fill: Some(fill),
        attributes: Some(attr_res),
        attr_prune: completed.attr_prune,
        weapon_set_split: completed.weapon_set_split,
        anoint: anoint_res,
        starter_attribute_reconciled: audit_outcome.starter_attribute_reconciled,
        final_audit: Some(audit_outcome.final_audit),
        staged_audits,
        staged_attribute_flips,
        objective: Some(audit_outcome.objective),
        spec: current_spec,
        tree_legality,
        provenance: Some(provenance),
        written_spec_path,
        timings_ms: timings,
        notes,
    })
}

/// Top-level convenience entry point for `poe2lab optimize`: spawns one persistent
/// [`PobSupervisor`], loads workspace assets, runs the complete M5 pipeline, and shuts down.
pub fn run_optimize(
    paths: &WorkspacePaths,
    input: &str,
    opts: &OptimizeOptions,
    boot_timeout: Duration,
    request_timeout: Duration,
) -> Result<OptimizeReport> {
    validate_exploration_noise(opts.exploration_noise)?;
    with_booted_supervisor(
        paths,
        boot_timeout,
        request_timeout,
        || OptimizerWorkspace::load(paths, input, opts.milestone.as_deref()),
        |sup, ws| {
            optimize_spec_with_supervisor(
                sup,
                ws.audit_resources(paths),
                ws.source.clone(),
                ws.input_format,
                &ws.spec,
                opts,
            )
        },
    )
}
