use std::path::Path;

use anyhow::{Context, Result};

use crate::buildspec::{
    BuildSpec, InputFormat, MilestoneContext, buildspec_to_xml, encode_share_code,
    load_buildspec_input,
};
use crate::character::validate::non_empty_trimmed;
use crate::character::{CharacterProfile, character_dir};
use crate::db::IndexDb;
use crate::export::{
    ExportOptions, ExportResources, InstallReport, resolve_milestones_to_stage,
    run_export_with_resources,
};
use crate::guardrails::{
    MilestoneStageContext, MilestoneVariantSource, canonical_milestone_index,
    derive_milestone_tree_only, derive_milestone_variant, fit_derived_spirit,
    has_sibling_milestone_override,
};
use crate::tree::{PassiveGraph, validate_tree_inferred};

use super::{
    ApiError, AppState, ExportRequest, ExportUiResponse, LoadedGameResources, StagedMilestoneView,
    TreeStateAttributeChoices, lock_ready_supervisor, resolve_planned_spec,
};

/// Canonical resolved BuildSpec and metadata for a UI workbench Act Split request.
#[derive(Debug, Clone)]
pub(crate) struct ResolvedUiMilestoneSpec {
    pub(crate) spec: BuildSpec,
    pub(crate) milestone_context: MilestoneContext,
    pub(crate) input_source: String,
    pub(crate) input_format: InputFormat,
    pub(crate) skills_derived: bool,
}

/// Resolves the exact `BuildSpec` for a `live` or `planned` spec file at `effective_milestone`.
///
/// For `planned` specs, derives or merges the requested Act Split via
/// [`derive_milestone_variant`] whenever an override exists or the requested split is
/// earlier than `spec.toml`'s target milestone, so tree, skills, gear, eval, and audit stay 100%
/// aligned. For `live` specs, preserves the captured live character snapshot while applying the
/// requested milestone context.
pub(crate) fn resolve_ui_milestone_spec(
    state: &AppState,
    res: &LoadedGameResources,
    profile: &CharacterProfile,
    spec_path: &Path,
    norm_source: &str,
    effective_milestone: &str,
) -> Result<ResolvedUiMilestoneSpec, ApiError> {
    let ms_profile = res
        .milestones
        .get(effective_milestone)
        .map_err(ApiError::bad_request)?;
    let milestone_context = ms_profile.to_milestone_context();

    let loaded = load_buildspec_input(&spec_path.display().to_string(), None, Some(&state.paths))
        .map_err(ApiError::bad_request)?;
    let mut spec = loaded.spec;
    let orig_milestone = non_empty_trimmed(Some(&spec.meta.milestone)).unwrap_or("endgame");
    let is_target_milestone = effective_milestone.eq_ignore_ascii_case(orig_milestone);
    let orig_pos = canonical_milestone_index(orig_milestone);
    let req_pos = canonical_milestone_index(effective_milestone);
    let is_live = norm_source == "live";
    let mut skills_derived = false;

    if !is_live
        && (has_sibling_milestone_override(spec_path, effective_milestone)
            || matches!((req_pos, orig_pos), (Some(r), Some(o)) if r < o))
    {
        let guardrail_profile = res
            .guardrails
            .get(&profile.guardrail_profile)
            .map_err(ApiError::bad_request)?;
        let db = res.db_pool.checkout()?;
        let stage_ctx = MilestoneStageContext::full(
            ms_profile,
            guardrail_profile,
            &res.starter_profiles,
            &res.graph,
            Some(&res.export_index),
            &db,
            false,
        );
        let staged =
            derive_milestone_variant(&spec, Some(spec_path), &stage_ctx, req_pos.unwrap_or(0))
                .map_err(ApiError::bad_request)?;
        spec = staged.spec;
        skills_derived = staged.skills_derived;
        milestone_context.strip_milestone_env_config(&mut spec.config);
    } else {
        spec.meta.milestone = effective_milestone.to_string();
        if is_live || !is_target_milestone {
            milestone_context.strip_milestone_env_config(&mut spec.config);
        }
    }
    res.quest_catalog.apply_character_quest_overrides(
        &mut spec,
        &milestone_context,
        &profile.quest_flags,
        &profile.quest_choices,
    );
    Ok(ResolvedUiMilestoneSpec {
        spec,
        milestone_context,
        input_source: loaded.source,
        input_format: loaded.format,
        skills_derived,
    })
}

/// Splits `spec.tree.nodes` into main-tree Set 0 nodes and ascendancy nodes (excluding start nodes).
pub(crate) fn split_set0_and_ascendancy(
    graph: &PassiveGraph,
    spec: &BuildSpec,
) -> (Vec<u32>, Vec<u32>) {
    spec.tree
        .nodes
        .iter()
        .copied()
        .filter(|&nid| !graph.node(nid).is_some_and(|n| n.is_start_node()))
        .partition(|&nid| graph.node(nid).is_none_or(|n| n.ascendancy_id.is_none()))
}

/// Builds lightweight staged passive tree views for every milestone from `act1` up to `spec`'s target.
pub(crate) fn build_staged_milestones_sync(
    res: &LoadedGameResources,
    spec: &BuildSpec,
    spec_path: &Path,
    profile: &CharacterProfile,
) -> Result<Vec<StagedMilestoneView>> {
    let target_milestone =
        non_empty_trimmed(Some(&spec.meta.milestone)).unwrap_or(&profile.current_milestone);
    let milestone_names = resolve_milestones_to_stage(&res.milestones, target_milestone, None)?;

    let mut staged = Vec::with_capacity(milestone_names.len());
    for (idx, ms_name) in milestone_names.iter().enumerate() {
        let ms_profile = res.milestones.get(ms_name)?;
        let derived =
            derive_milestone_tree_only(spec, Some(spec_path), ms_profile, &res.graph, false, idx)?;
        let (set0, ascendancy) = split_set0_and_ascendancy(&res.graph, &derived.spec);
        let tree = derived.spec.tree;
        let ws_max = tree
            .weapon_set_1
            .len()
            .max(tree.weapon_set_2.len())
            .max(tree.weapon_set_3.len());
        let point_count = set0
            .iter()
            .filter(|&&nid| !res.graph.node(nid).is_some_and(|n| n.is_free))
            .count()
            + ws_max;
        staged.push(StagedMilestoneView {
            milestone: derived.milestone,
            level: derived.level,
            has_override: matches!(derived.source, MilestoneVariantSource::OverrideFile(_)),
            set0,
            weapon_set_1: tree.weapon_set_1,
            weapon_set_2: tree.weapon_set_2,
            weapon_set_3: tree.weapon_set_3,
            ascendancy,
            attributes: TreeStateAttributeChoices {
                str: tree.attributes.str,
                dex: tree.attributes.dex,
                int: tree.attributes.int,
            },
            variants: tree
                .variants
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
            point_count,
        });
    }
    Ok(staged)
}

pub(crate) fn make_export_resources<'a>(
    res: &'a LoadedGameResources,
    db: &'a IndexDb,
) -> ExportResources<'a> {
    ExportResources {
        db,
        index: &res.export_index,
        graph: &res.graph,
        keys: &res.keys,
        milestones: &res.milestones,
        guardrails: &res.guardrails,
        starter_profile: &res.starter_profiles,
    }
}

pub(super) fn export_sync(
    state: &AppState,
    slug: &str,
    body: ExportRequest,
) -> Result<ExportUiResponse, ApiError> {
    let (clean_slug, profile, spec_path) = resolve_planned_spec(&state.paths, slug)?;
    let out_dir = character_dir(&state.paths, &clean_slug)?.join("export");
    let opts = ExportOptions {
        out_dir: Some(out_dir),
        install: body.install,
        create: body.create_dir,
        install_dir: body.install_dir,
        ..Default::default()
    };
    let res = state.resources();
    let db = res.db_pool.checkout()?;
    let resources = make_export_resources(&res, &db);
    let mut sup = lock_ready_supervisor(state)?;
    let report = run_export_with_resources(
        &state.paths,
        &spec_path.display().to_string(),
        &opts,
        false,
        &resources,
        &mut sup,
    )
    .map_err(ApiError::bad_request)?;

    let share_code = if let Some(ms) = non_empty_trimmed(body.milestone.as_deref()) {
        let resolved = resolve_ui_milestone_spec(state, &res, &profile, &spec_path, "planned", ms)?;
        let (mut spec, ms_ctx) = (resolved.spec, resolved.milestone_context);
        if resolved.skills_derived
            && validate_tree_inferred(&res.graph, &spec, &ms_ctx, false)
                .1
                .legal
        {
            fit_derived_spirit(&mut sup, &res.keys, &mut spec, &ms_ctx, &db)
                .map_err(ApiError::bad_request)?;
        }
        buildspec_to_xml(&spec, &ms_ctx)
            .context("failed to render XML for Act Split share code")
            .and_then(|xml| encode_share_code(&xml).context("failed to encode PoB2 share code"))
            .map_err(ApiError::bad_request)?
    } else {
        report.share_code
    };
    let files = report.staged_files.into_iter().map(|f| f.path).collect();
    Ok(ExportUiResponse {
        share_code,
        files,
        installed_paths: installed_paths(report.install),
        warnings: report.warnings,
    })
}

pub(crate) fn installed_paths(install: Option<InstallReport>) -> Vec<String> {
    install
        .into_iter()
        .flat_map(|install| install.installed_files)
        .map(|file| file.destination_path)
        .collect()
}
