use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::buildspec::schema::{CharacterOverride, TreeOverride};
use crate::buildspec::{
    BuildSpec, BuildSpecOverride, InputFormat, MilestoneContext, buildspec_to_xml,
    encode_share_code, load_buildspec_input,
};
use crate::character::{CharacterProfile, character_dir};
use crate::config::WorkspacePaths;
use crate::db::ActFilter;
use crate::export::{
    ExportOptions, ExportResources, resolve_milestones_to_stage, run_export_with_resources,
};
use crate::guardrails::{
    MilestoneProfile, MilestoneVariantSource, canonical_milestone_index,
    derive_milestone_tree_only, derive_milestone_variant_opt_index, has_sibling_milestone_override,
};
use crate::tree::PassiveGraph;

use super::{
    ApiError, AppState, ExportRequest, ExportUiResponse, LoadedGameResources, StagedMilestoneView,
    TreeSaveRequest, TreeStateAttributeChoices, resolve_char_profile_and_spec_path,
};

/// Canonical resolved BuildSpec and metadata for a UI workbench Act Split request.
#[derive(Debug, Clone)]
pub(crate) struct ResolvedUiMilestoneSpec {
    pub(crate) base_spec: BuildSpec,
    pub(crate) spec: BuildSpec,
    pub(crate) milestone: String,
    pub(crate) milestone_context: MilestoneContext,
    pub(crate) source: MilestoneVariantSource,
    pub(crate) input_source: String,
    pub(crate) input_format: InputFormat,
    pub(crate) is_target_milestone: bool,
}

/// Resolves the exact `BuildSpec` for `(spec_source, effective_milestone)` in the UI workbench.
///
/// For `planned` specs, derives or merges the requested Act Split via
/// [`derive_milestone_variant_opt_index`] whenever an override exists or the requested split is
/// earlier than `spec.toml`'s target milestone, so tree, skills, gear, eval, and audit stay 100%
/// aligned. For `live` specs, preserves the captured live character snapshot while applying the
/// requested milestone context.
pub(crate) fn resolve_ui_milestone_spec(
    paths: &WorkspacePaths,
    res: &LoadedGameResources,
    profile: &CharacterProfile,
    spec_path: &Path,
    norm_source: &str,
    effective_milestone: &str,
) -> Result<ResolvedUiMilestoneSpec, ApiError> {
    let ms_profile = res
        .milestones
        .get(effective_milestone)
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    let milestone_context = ms_profile.to_milestone_context();
    let spec_path_str = spec_path.display().to_string();

    let base_loaded = load_buildspec_input(&spec_path_str, None, Some(paths))
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    let base_spec = base_loaded.spec;
    let orig_milestone = {
        let m = base_spec.meta.milestone.trim();
        if m.is_empty() { "endgame" } else { m }
    };
    let is_target_milestone = effective_milestone.eq_ignore_ascii_case(orig_milestone);

    if norm_source == "live" {
        let mut live_spec = base_spec.clone();
        live_spec.meta.milestone = effective_milestone.to_string();
        milestone_context.strip_milestone_owned_config(&mut live_spec.config);
        return Ok(ResolvedUiMilestoneSpec {
            base_spec,
            spec: live_spec,
            milestone: effective_milestone.to_string(),
            milestone_context,
            source: MilestoneVariantSource::TargetSpec,
            input_source: base_loaded.source,
            input_format: base_loaded.format,
            is_target_milestone,
        });
    }

    let has_override = has_sibling_milestone_override(spec_path, effective_milestone);
    let orig_pos = canonical_milestone_index(orig_milestone);
    let req_pos = canonical_milestone_index(effective_milestone);
    let needs_staging = has_override || matches!((req_pos, orig_pos), (Some(r), Some(o)) if r < o);

    if needs_staging {
        let guardrail_profile = res
            .guardrails
            .get(&profile.guardrail_profile)
            .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
        let db = res.db_pool.checkout()?;
        let mut staged = derive_milestone_variant_opt_index(
            &base_spec,
            Some(spec_path),
            ms_profile,
            guardrail_profile,
            &res.starter_profiles,
            &res.graph,
            Some(&res.export_index),
            &db,
            false,
            req_pos.unwrap_or(0),
        )
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
        milestone_context.strip_milestone_owned_config(&mut staged.spec.config);
        return Ok(ResolvedUiMilestoneSpec {
            base_spec,
            spec: staged.spec,
            milestone: effective_milestone.to_string(),
            milestone_context,
            source: staged.source,
            input_source: base_loaded.source,
            input_format: base_loaded.format,
            is_target_milestone,
        });
    }

    let mut target_spec = base_spec.clone();
    target_spec.meta.milestone = effective_milestone.to_string();
    if !is_target_milestone {
        milestone_context.strip_milestone_owned_config(&mut target_spec.config);
    }
    Ok(ResolvedUiMilestoneSpec {
        base_spec,
        spec: target_spec,
        milestone: effective_milestone.to_string(),
        milestone_context,
        source: MilestoneVariantSource::TargetSpec,
        input_source: base_loaded.source,
        input_format: base_loaded.format,
        is_target_milestone,
    })
}

/// Persists a validated passive tree edit to either `spec.toml` (when editing the build's base
/// target milestone without a sibling override) or `spec.<milestone>.toml` (preserving any existing
/// skill/item/config overrides for that Act Split without clobbering the base build).
pub(crate) fn save_milestone_tree_spec(
    spec_path: &Path,
    effective_milestone: &str,
    is_target_milestone: bool,
    ms_profile: &MilestoneProfile,
    candidate_spec: &BuildSpec,
) -> Result<PathBuf, ApiError> {
    let has_override = has_sibling_milestone_override(spec_path, effective_milestone);
    if is_target_milestone && !has_override {
        let toml_text = candidate_spec
            .to_toml_string()
            .context("failed to serialize updated BuildSpec")?;
        fs::write(spec_path, toml_text)
            .with_context(|| format!("failed to write {}", spec_path.display()))?;
        return Ok(spec_path.to_path_buf());
    }

    let parent = spec_path
        .parent()
        .ok_or_else(|| ApiError::BadRequest("invalid spec path parent".to_string()))?;
    let stem = spec_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("spec");
    let override_path = parent.join(format!("{stem}.{effective_milestone}.toml"));

    let mut ov = if override_path.is_file() {
        BuildSpecOverride::from_file(&override_path)
            .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?
    } else {
        BuildSpecOverride::default()
    };

    let char_ov = ov.character.get_or_insert_with(CharacterOverride::default);
    if char_ov.level.is_none() {
        char_ov.level = Some(candidate_spec.character.level.min(ms_profile.level).max(1));
    }

    let t = &candidate_spec.tree;
    ov.tree = Some(TreeOverride {
        nodes: Some(t.nodes.clone()),
        weapon_set_1: Some(t.weapon_set_1.clone()),
        weapon_set_2: Some(t.weapon_set_2.clone()),
        weapon_set_3: Some(t.weapon_set_3.clone()),
        attributes: Some(t.attributes.clone()),
        variants: Some(t.variants.clone()),
        jewels: Some(t.jewels.clone()),
        required: Some(t.required.clone()),
        allocation_order: Some(t.allocation_order.clone()),
        mastery_effects: Some(t.mastery_effects.clone()),
    });

    let toml_text =
        toml::to_string_pretty(&ov).context("failed to serialize milestone BuildSpecOverride")?;
    fs::write(&override_path, toml_text)
        .with_context(|| format!("failed to write {}", override_path.display()))?;
    Ok(override_path)
}

/// Resolves an optional milestone query parameter into an [`ActFilter`].
pub(crate) fn resolve_optional_act_filter(
    res: &LoadedGameResources,
    milestone: Option<&str>,
) -> Result<Option<ActFilter>, ApiError> {
    milestone
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|m| {
            res.milestones
                .get(m)
                .map(|p| p.to_act_filter())
                .map_err(|e| ApiError::BadRequest(format!("{e:#}")))
        })
        .transpose()
}

/// Applies node, weapon-set, attribute, and variant updates from a [`TreeSaveRequest`] to `spec`
/// and prunes unallocated jewels/variants/allocation_order entries.
pub(crate) fn apply_tree_save_payload(
    spec: &mut BuildSpec,
    body: TreeSaveRequest,
) -> Result<(), ApiError> {
    let mut merged_set0 = Vec::with_capacity(body.set0.len() + body.ascendancy.len());
    let mut seen_set0 = BTreeSet::new();
    for nid in body.set0.into_iter().chain(body.ascendancy) {
        if seen_set0.insert(nid) {
            merged_set0.push(nid);
        }
    }
    spec.tree.nodes = merged_set0;
    spec.tree.weapon_set_1 = body.weapon_set_1;
    spec.tree.weapon_set_2 = body.weapon_set_2;
    spec.tree.weapon_set_3 = body.weapon_set_3;

    if let Some(attrs) = body.attributes {
        spec.tree.attributes.str = attrs.str;
        spec.tree.attributes.dex = attrs.dex;
        spec.tree.attributes.int = attrs.int;
    }

    let mut parsed_variants = BTreeMap::new();
    for (k, v) in body.variants {
        let nid: u32 = k
            .trim()
            .parse()
            .map_err(|_| ApiError::BadRequest(format!("invalid variant node ID '{k}'")))?;
        parsed_variants.insert(nid, v);
    }
    spec.tree.variants = parsed_variants;

    let alloc: BTreeSet<u32> = spec
        .tree
        .nodes
        .iter()
        .chain(spec.tree.weapon_set_1.iter())
        .chain(spec.tree.weapon_set_2.iter())
        .chain(spec.tree.weapon_set_3.iter())
        .copied()
        .collect();
    let tree = &mut spec.tree;
    tree.jewels.retain(|nid, _| alloc.contains(nid));
    tree.variants.retain(|nid, _| alloc.contains(nid));
    tree.allocation_order.retain(|nid| alloc.contains(nid));
    let attrs = &mut tree.attributes;
    attrs.other.retain(|nid, _| {
        alloc.contains(nid)
            && !attrs.str.contains(nid)
            && !attrs.dex.contains(nid)
            && !attrs.int.contains(nid)
    });
    Ok(())
}

/// Generates a PoB2 share code for the resolved Act Split `BuildSpec`.
pub(crate) fn encode_milestone_share_code(
    spec: &BuildSpec,
    milestone_ctx: &MilestoneContext,
) -> Result<String> {
    let xml = buildspec_to_xml(spec, milestone_ctx)
        .context("failed to render XML for Act Split share code")?;
    encode_share_code(&xml).context("failed to encode PoB2 share code")
}

/// Splits `spec.tree.nodes` into main-tree Set 0 nodes and ascendancy nodes (excluding start nodes).
pub(crate) fn split_set0_and_ascendancy(
    graph: &PassiveGraph,
    spec: &BuildSpec,
) -> (Vec<u32>, Vec<u32>) {
    let mut set0 = Vec::new();
    let mut ascendancy = Vec::new();
    for &nid in &spec.tree.nodes {
        let Some(node) = graph.node(nid) else {
            set0.push(nid);
            continue;
        };
        if node.is_start_node() {
            continue;
        }
        if node.ascendancy_id.is_some() {
            ascendancy.push(nid);
        } else {
            set0.push(nid);
        }
    }
    (set0, ascendancy)
}

/// Builds lightweight staged passive tree views for every milestone from `act1` up to `spec`'s target.
pub(crate) fn build_staged_milestones_sync(
    res: &LoadedGameResources,
    spec: &BuildSpec,
    spec_path: &Path,
    profile: &CharacterProfile,
) -> Result<Vec<StagedMilestoneView>> {
    let target_milestone = if spec.meta.milestone.trim().is_empty() {
        profile.current_milestone.as_str()
    } else {
        spec.meta.milestone.trim()
    };
    let milestone_names = resolve_milestones_to_stage(&res.milestones, target_milestone, None)?;

    let mut staged = Vec::with_capacity(milestone_names.len());
    for (idx, ms_name) in milestone_names.iter().enumerate() {
        let ms_profile = res.milestones.get(ms_name)?;
        let derived =
            derive_milestone_tree_only(spec, Some(spec_path), ms_profile, &res.graph, false, idx)?;
        let (set0, ascendancy) = split_set0_and_ascendancy(&res.graph, &derived.spec);
        let ws_max = derived
            .spec
            .tree
            .weapon_set_1
            .len()
            .max(derived.spec.tree.weapon_set_2.len())
            .max(derived.spec.tree.weapon_set_3.len());
        let point_count = set0.len() + ws_max;
        let variants = derived
            .spec
            .tree
            .variants
            .iter()
            .map(|(&k, &v)| (k.to_string(), v))
            .collect();
        staged.push(StagedMilestoneView {
            milestone: derived.milestone,
            level: derived.level,
            has_override: matches!(derived.source, MilestoneVariantSource::OverrideFile(_)),
            set0,
            weapon_set_1: derived.spec.tree.weapon_set_1,
            weapon_set_2: derived.spec.tree.weapon_set_2,
            weapon_set_3: derived.spec.tree.weapon_set_3,
            ascendancy,
            attributes: TreeStateAttributeChoices {
                str: derived.spec.tree.attributes.str,
                dex: derived.spec.tree.attributes.dex,
                int: derived.spec.tree.attributes.int,
            },
            variants,
            point_count,
        });
    }
    Ok(staged)
}

pub(super) fn export_sync(
    state: &AppState,
    slug: &str,
    body: ExportRequest,
) -> Result<ExportUiResponse, ApiError> {
    let (clean_slug, profile, spec_path, _) =
        resolve_char_profile_and_spec_path(&state.paths, slug, "planned")?;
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
    let resources = ExportResources {
        db: &db,
        index: &res.export_index,
        graph: &res.graph,
        milestones: &res.milestones,
        guardrails: &res.guardrails,
        starter_profile: &res.starter_profiles,
    };
    let report = run_export_with_resources(
        &state.paths,
        &spec_path.display().to_string(),
        &opts,
        false,
        &resources,
    )
    .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;

    let share_code = if let Some(ms) = body
        .milestone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let resolved =
            resolve_ui_milestone_spec(&state.paths, &res, &profile, &spec_path, "planned", ms)?;
        encode_milestone_share_code(&resolved.spec, &resolved.milestone_context)
            .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?
    } else {
        report.share_code
    };
    let files = report.staged_files.into_iter().map(|f| f.path).collect();
    let installed_paths = report
        .install
        .map(|inst| {
            inst.installed_files
                .into_iter()
                .map(|r| r.destination_path)
                .collect()
        })
        .unwrap_or_default();

    Ok(ExportUiResponse {
        share_code,
        files,
        installed_paths,
        warnings: report.warnings,
    })
}
