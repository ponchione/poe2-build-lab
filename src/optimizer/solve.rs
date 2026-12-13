use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::buildspec::{BuildSpec, buildspec_to_xml};
use crate::config::WorkspacePaths;
use crate::db::IndexDb;
use crate::eval::InputFormat;
use crate::guardrails::{
    GuardrailsFile, MilestonesFile, OutputKeyRegistry, StarterGearProfileFile,
};
use crate::pob::PobSupervisor;
use crate::tree::{PassiveGraph, validate_tree_inferred};

use super::helpers::{
    OptimizerWorkspace, validate_exploration_noise, with_booted_supervisor,
    write_optional_buildspec,
};
use super::stages::{TreeStagesConfig, TreeStagesOutcome, run_tree_pipeline_stages};
use super::types::{SolveTreeOptions, SolveTreeReport};

/// Runs the tree-solver pipeline (Ascendancy -> Steiner backbone -> Greedy fill -> Attributes
/// -> optional Weapon-Set Split) using an existing [`PobSupervisor`].
#[allow(clippy::too_many_arguments)]
pub fn solve_tree_with_supervisor(
    paths: &WorkspacePaths,
    sup: &mut PobSupervisor,
    graph: &PassiveGraph,
    db: &IndexDb,
    keys: &OutputKeyRegistry,
    milestones: &MilestonesFile,
    guardrails: &GuardrailsFile,
    starter_profiles: &StarterGearProfileFile,
    source: String,
    input_format: InputFormat,
    base_spec: &BuildSpec,
    opts: &SolveTreeOptions,
) -> Result<SolveTreeReport> {
    let cfg = TreeStagesConfig::from_solve_options(opts);
    let completed = match run_tree_pipeline_stages(
        paths,
        sup,
        graph,
        db,
        keys,
        milestones,
        guardrails,
        starter_profiles,
        base_spec,
        &cfg,
    )? {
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
                seed: opts.seed,
                upstream: aborted.header.upstream,
                worker: aborted.header.worker_hello,
                preflight_pass1: Some(aborted.header.preflight_pass1),
                ascendancy: None,
                backbone: None,
                greedy_fill: None,
                attributes: None,
                weapon_set_split: None,
                spec: aborted.preflight_spec,
                tree_legality: aborted.tree_legality,
                written_spec_path: None,
                timings_ms: aborted.header.timings,
            });
        }
        TreeStagesOutcome::Completed(c) => *c,
    };

    let milestone_ctx = milestones
        .get(&completed.header.effective_milestone)?
        .to_milestone_context();
    let (_, tree_legality) =
        validate_tree_inferred(graph, &completed.spec, &milestone_ctx, opts.strict_ws_pool);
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

    let written_spec_path =
        write_optional_buildspec(&completed.spec, opts.out_spec_path.as_deref())?;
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
        seed: opts.seed,
        upstream: completed.header.upstream,
        worker: completed.header.worker_hello,
        preflight_pass1: Some(completed.header.preflight_pass1),
        ascendancy: Some(completed.ascendancy),
        backbone: Some(completed.backbone),
        greedy_fill: completed.greedy_fill,
        attributes: completed.attributes,
        weapon_set_split: completed.weapon_set_split,
        spec: completed.spec,
        tree_legality,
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
    validate_exploration_noise(opts.exploration_noise)?;
    with_booted_supervisor(
        paths,
        boot_timeout,
        request_timeout,
        || OptimizerWorkspace::load(paths, input, opts.milestone.as_deref()),
        |sup, ws| {
            solve_tree_with_supervisor(
                paths,
                sup,
                &ws.graph,
                &ws.db,
                &ws.keys,
                &ws.milestones,
                &ws.guardrails,
                &ws.starter_profiles,
                ws.source,
                ws.input_format,
                &ws.spec,
                opts,
            )
        },
    )
}
