use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::buildspec::{BuildSpec, buildspec_to_xml};
use crate::config::WorkspacePaths;
use crate::eval::InputFormat;
use crate::guardrails::AuditResources;
use crate::pob::PobSupervisor;
use crate::tree::validate_tree_inferred;

use super::helpers::{
    OptimizerWorkspace, validate_exploration_noise, with_booted_supervisor, write_optional_outputs,
};
use super::provenance::RunTool;
use super::provenance_build::{ProvenanceInputs, build_pick_provenance, provenance_run};
use super::run_status::{description_with_status, run_status_line};
use super::stages::{TreeStagesConfig, TreeStagesOutcome, run_tree_pipeline_stages};
use super::types::{SolveTreeOptions, SolveTreeReport};

/// Runs the tree-solver pipeline (Ascendancy -> Steiner backbone -> Greedy fill -> Attributes
/// -> optional Weapon-Set Split) using an existing [`PobSupervisor`].
pub fn solve_tree_with_supervisor(
    sup: &mut PobSupervisor,
    res: AuditResources<'_>,
    source: String,
    input_format: InputFormat,
    base_spec: &BuildSpec,
    opts: &SolveTreeOptions,
) -> Result<SolveTreeReport> {
    let cfg = TreeStagesConfig {
        search: &opts.search,
        run_greedy_and_beyond: !opts.backbone_only,
        run_attributes: !opts.skip_attributes,
        run_weapon_set_split: opts.run_weapon_set_split,
        record_optimize_notes: false,
    };
    let mut completed = match run_tree_pipeline_stages(sup, res, base_spec, &cfg)? {
        TreeStagesOutcome::Aborted(aborted) => {
            let aborted = *aborted;
            return Ok(SolveTreeReport {
                solved: false,
                engine_unverified: true,
                aborted_reason: Some(aborted.aborted_reason),
                input: source,
                input_format,
                profile: aborted.header.effective_profile_name,
                milestone: aborted.header.effective_milestone,
                seed: opts.search.seed,
                upstream: aborted.header.upstream,
                worker: aborted.header.worker_hello,
                preflight_pass1: Some(aborted.header.preflight_pass1),
                ascendancy: None,
                backbone: None,
                greedy_fill: None,
                attributes: None,
                attr_prune: None,
                weapon_set_split: None,
                spec: aborted.preflight_spec,
                tree_legality: aborted.tree_legality,
                provenance: None,
                written_spec_path: None,
                timings_ms: aborted.header.timings,
            });
        }
        TreeStagesOutcome::Completed(c) => *c,
    };

    let milestone_ctx = res
        .milestones
        .get(&completed.header.effective_milestone)?
        .to_milestone_context();
    let (_, tree_legality) = validate_tree_inferred(
        res.graph,
        &completed.spec,
        &milestone_ctx,
        opts.search.strict_ws_pool,
    );
    if !tree_legality.legal {
        let codes: Vec<&str> = tree_legality
            .violations
            .iter()
            .map(|v| v.code.as_str())
            .collect();
        bail!(
            "solve_tree invariant violated: final tree failed §6.4 legality: {:?}",
            codes
        );
    }
    let final_xml = buildspec_to_xml(&completed.spec, &milestone_ctx)
        .context("failed to render final solved tree XML")?;
    sup.ensure_loaded_xml(&final_xml)
        .context("final Tier C verification failed for solved tree")?;

    let run = provenance_run(RunTool::SolveTree, &source, &completed.header, &cfg, false);
    completed.spec.meta.description = Some(description_with_status(
        completed.spec.meta.description.as_deref(),
        &run_status_line(&run),
    ));
    let provenance = build_pick_provenance(ProvenanceInputs {
        graph: res.graph,
        run,
        base_spec,
        extra_required: &opts.search.extra_required,
        ascendancy: &completed.ascendancy,
        backbone: &completed.backbone,
        greedy_fill: completed.greedy_fill.as_ref(),
        attributes: completed.attributes.as_ref(),
        attr_prune: completed.attr_prune.as_ref(),
        weapon_set_split: completed.weapon_set_split.as_ref(),
        final_spec: &completed.spec,
        strict_ws_pool: opts.search.strict_ws_pool,
    });
    let written_spec_path = write_optional_outputs(
        &completed.spec,
        Some(&provenance),
        opts.search.out_spec_path.as_deref(),
    )?;
    let mut timings = completed.header.timings;
    timings.total_ms = completed.header.total_started.elapsed().as_millis() as u64;

    Ok(SolveTreeReport {
        solved: true,
        engine_unverified: completed.header.preflight_pass1.engine_unverified,
        aborted_reason: None,
        input: source,
        input_format,
        profile: completed.header.effective_profile_name,
        milestone: completed.header.effective_milestone,
        seed: opts.search.seed,
        upstream: completed.header.upstream,
        worker: completed.header.worker_hello,
        preflight_pass1: Some(completed.header.preflight_pass1),
        ascendancy: Some(completed.ascendancy),
        backbone: Some(completed.backbone),
        greedy_fill: completed.greedy_fill,
        attributes: completed.attributes,
        attr_prune: completed.attr_prune,
        weapon_set_split: completed.weapon_set_split,
        spec: completed.spec,
        tree_legality,
        provenance: Some(provenance),
        written_spec_path,
        timings_ms: timings,
    })
}

/// Top-level convenience entry point for `poe2lab solve-tree`: spawns a single persistent
/// [`PobSupervisor`], loads workspace assets, runs tree solving, and shuts down cleanly.
pub fn run_solve_tree(
    paths: &WorkspacePaths,
    input: &str,
    opts: &SolveTreeOptions,
    boot_timeout: Duration,
    request_timeout: Duration,
) -> Result<SolveTreeReport> {
    validate_exploration_noise(opts.search.exploration_noise)?;
    with_booted_supervisor(
        paths,
        boot_timeout,
        request_timeout,
        || OptimizerWorkspace::load(paths, input, opts.search.milestone.as_deref()),
        |sup, ws| {
            solve_tree_with_supervisor(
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
