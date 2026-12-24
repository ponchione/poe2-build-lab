pub mod filter;
mod filter_catalog;
mod filter_gear;
mod filter_loot;
mod filter_style;
mod filter_syntax;
pub mod ggg_build;
mod ggg_item_text;
pub mod install;
pub mod live_notes;
mod runner;
pub mod staging;
#[cfg(test)]
mod tests;

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::buildspec::{buildspec_to_xml, encode_share_code, load_buildspec_input};
use crate::config::WorkspacePaths;
use crate::db::IndexDb;
use crate::eval::{InputFormat, UpstreamPins};
use crate::guardrails::{
    GuardrailsFile, MilestonesFile, OutputKeyRegistry, StarterGearProfileFile, fit_derived_spirit,
    has_sibling_milestone_override,
};
use crate::pob::PobSupervisor;
use crate::tree::{PassiveGraph, TreeViolation, validate_tree_inferred};

pub use filter::{
    FILTER_DIR_ENV, FilterExportOptions, FilterExportReport, FilterInput, FilterStrictness,
    GeneratedBuildFilter, generate_build_filter, resolve_poe2_filter_dir, run_filter_export,
    run_filter_export_with_db,
};
pub use filter_catalog::LootTiers;
pub use filter_style::{FilterLegendEntry, Look};
pub use filter_syntax::validate_filter_syntax;
pub use ggg_build::{
    Build, BuildInventorySlot, BuildPassive, BuildPassiveEntry, BuildSkill, BuildSkillEntry,
    BuildSupport, BuildSupportEntry, ExportIndex, ExportWarning, ExportWarningCode, GemDbRecord,
    InventorySlotMapping, PassiveDbRecord, SerializeBuildOptions, SerializedGggBuild,
    build_ggg_build, format_item_additional_text, sanitize_note_preserving_markup,
    serialize_ggg_build, strip_braces, validate_ggg_build, validate_ggg_build_json,
};
pub use install::{
    BUILD_PLANNER_DIR_ENV, InstallError, InstallPathSource, InstallReport, InstalledFileRecord,
    ResolvedInstallDir, WORKSPACE_CONFIG_FILENAME, install_build_files,
    load_config_build_planner_dir, normalize_install_path, pure_windows_to_wsl_path,
    resolve_build_planner_dir,
};
pub use live_notes::{LiveBuildNotes, apply_live_notes_to_build};
pub use runner::run_export_with_legality;
use runner::{enforce_export_tree_legality, resolve_slug};
pub use staging::{
    CANONICAL_MILESTONES, MilestoneStageContext, MilestoneVariantSource, StagedBuildArtifact,
    StagedMilestoneSpec, StagingMode, build_staged_artifacts, derive_milestone_variant,
    milestone_display_label, resolve_milestones_to_stage, sanitize_filename_component,
};

/// Options controlling `poe2lab export` (§6.7).
#[derive(Debug, Clone, Default)]
pub struct ExportOptions {
    /// Override output directory (defaults to `<workspace>/builds/<slug>/export/`).
    pub out_dir: Option<PathBuf>,
    /// Optional explicit milestones to stage (defaults to `act1..=<target milestone>`).
    pub milestones: Option<Vec<String>>,
    /// Staging layout (`PerMilestone` default per §6.7 until Q1 is confirmed).
    pub staging_mode: StagingMode,
    /// Copy exported `.build` files to Windows `BuildPlanner` directory via `/mnt/c`.
    pub install: bool,
    /// Allow `--install` to create the `BuildPlanner` directory if missing.
    pub create: bool,
    /// Explicit override for `--install` target directory (takes highest precedence).
    pub install_dir: Option<PathBuf>,
    /// Optional URL written to the `.build` `link` field (§2.6 `?link`).
    pub link: Option<String>,
    /// Enforce §6.4 Rule 3 `strict_ws_pool` when deriving and validating milestone prefix trees.
    pub strict_ws_pool: bool,
    /// Optional concise live companion notes injected into `.build` descriptions and `additional_text`.
    pub live_notes: Option<LiveBuildNotes>,
}

/// Summary of one exported `.build` file written to disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportedBuildFile {
    pub filename: String,
    pub path: String,
    pub milestone: String,
    pub level: u8,
    pub source: MilestoneVariantSource,
    pub tree_legal: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tree_violations: Vec<TreeViolation>,
    pub passives_count: usize,
    pub skills_count: usize,
    pub inventory_slots_count: usize,
    pub warnings_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spirit_disabled: Vec<String>,
}

/// Complete structured report emitted by `poe2lab export` (§6.7).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportReport {
    pub input: String,
    pub input_format: InputFormat,
    pub slug: String,
    pub target_milestone: String,
    pub staging_mode: StagingMode,
    pub upstream: UpstreamPins,
    pub out_dir: String,
    pub share_code_path: String,
    pub share_code: String,
    pub staged_files: Vec<ExportedBuildFile>,
    #[serde(default)]
    pub warnings: Vec<ExportWarning>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install: Option<InstallReport>,
}

/// Pre-loaded workspace resources passed into [`run_export_with_resources`] so long-lived hosts
/// (such as MCP or UI) avoid re-reading `data/poe2.db`, `data.json`, and profile files on every export.
pub struct ExportResources<'a> {
    pub db: &'a IndexDb,
    pub index: &'a ExportIndex,
    pub graph: &'a PassiveGraph,
    pub keys: &'a OutputKeyRegistry,
    pub milestones: &'a MilestonesFile,
    pub guardrails: &'a GuardrailsFile,
    pub starter_profile: &'a StarterGearProfileFile,
}

/// Run the full M4.1 export pipeline with strict §6.4 tree legality enforcement (`allow_illegal = false`).
pub fn run_export(
    paths: &WorkspacePaths,
    input: &str,
    opts: &ExportOptions,
) -> Result<ExportReport> {
    run_export_with_legality(paths, input, opts, false)
}

/// Run the full M4.1 export pipeline reusing pre-loaded [`ExportResources`] and a PoB2 worker.
pub fn run_export_with_resources(
    paths: &WorkspacePaths,
    spec_input: &str,
    opts: &ExportOptions,
    allow_illegal: bool,
    resources: &ExportResources<'_>,
    sup: &mut PobSupervisor,
) -> Result<ExportReport> {
    let lock = paths.load_vendor_lock()?;
    let upstream = UpstreamPins::from_lock(&lock);

    let loaded = load_buildspec_input(spec_input, None, Some(paths))?;
    let source = loaded.source;
    let input_format = loaded.format;
    let spec = loaded.spec;
    let base_spec_path = match input_format {
        InputFormat::BuildSpecToml | InputFormat::BuildSpecJson => {
            let p = Path::new(spec_input.trim());
            p.is_file().then(|| p.to_path_buf())
        }
        _ => None,
    };

    let slug = resolve_slug(&spec, base_spec_path.as_deref());
    let safe_slug = sanitize_filename_component(&slug);

    let target_milestone = if spec.meta.milestone.trim().is_empty() {
        resources.milestones.default_milestone.clone()
    } else {
        spec.meta.milestone.trim().to_string()
    };
    let target_milestone_profile = resources.milestones.get(&target_milestone)?;

    let profile_name = if spec.meta.profile.trim().is_empty() {
        resources.guardrails.default_profile.as_str()
    } else {
        spec.meta.profile.trim()
    };
    let guardrail_profile = resources.guardrails.get(profile_name).or_else(|_| {
        resources
            .guardrails
            .get(&resources.guardrails.default_profile)
    })?;

    let target_ctx = target_milestone_profile.to_milestone_context();
    let (_, target_tree_validation) =
        validate_tree_inferred(resources.graph, &spec, &target_ctx, opts.strict_ws_pool);

    let milestone_names = resolve_milestones_to_stage(
        resources.milestones,
        &target_milestone,
        opts.milestones.as_deref(),
    )?;

    let mut staged_specs = Vec::with_capacity(milestone_names.len());
    for (idx, ms_name) in milestone_names.iter().enumerate() {
        let ms_profile = resources.milestones.get(ms_name)?;
        let reuse_target = ms_profile.name == target_milestone
            && !base_spec_path
                .as_deref()
                .is_some_and(|p| has_sibling_milestone_override(p, &ms_profile.name));
        let stage = if reuse_target {
            let mut cloned = spec.clone();
            cloned.meta.milestone = ms_profile.name.clone();
            StagedMilestoneSpec {
                index: idx,
                milestone: ms_profile.name.clone(),
                level: cloned.character.level,
                source: MilestoneVariantSource::TargetSpec,
                spec: cloned,
                tree_validation: target_tree_validation.clone(),
                skills_derived: false,
            }
        } else {
            let stage_ctx = MilestoneStageContext::full(
                ms_profile,
                guardrail_profile,
                resources.starter_profile,
                resources.graph,
                Some(resources.index),
                resources.db,
                opts.strict_ws_pool,
            );
            derive_milestone_variant(&spec, base_spec_path.as_deref(), &stage_ctx, idx)?
        };
        staged_specs.push(stage);
    }

    enforce_export_tree_legality(
        &target_milestone,
        &target_tree_validation,
        &staged_specs,
        allow_illegal,
        opts.install,
    )?;

    let mut spirit_disabled_per_stage: Vec<Vec<String>> = Vec::with_capacity(staged_specs.len());
    for stage in &mut staged_specs {
        let dropped = if stage.skills_derived && stage.tree_validation.legal {
            let ms_ctx = resources
                .milestones
                .get(&stage.milestone)?
                .to_milestone_context();
            fit_derived_spirit(sup, resources.keys, &mut stage.spec, &ms_ctx, resources.db)?
                .into_iter()
                .map(|d| d.skill_name)
                .collect()
        } else {
            Vec::new()
        };
        spirit_disabled_per_stage.push(dropped);
    }

    let xml = buildspec_to_xml(&spec, &target_ctx)
        .with_context(|| format!("failed to render PoB2 XML for '{source}'"))?;
    let share_code = encode_share_code(&xml)
        .with_context(|| format!("failed to encode PoB2 share code for '{source}'"))?;

    let artifacts = build_staged_artifacts(
        &slug,
        &staged_specs,
        resources.graph,
        resources.index,
        opts.staging_mode,
        opts.link.as_deref(),
    )?;

    let out_dir = opts
        .out_dir
        .clone()
        .unwrap_or_else(|| paths.root.join("builds").join(&safe_slug).join("export"));
    fs::create_dir_all(&out_dir)
        .with_context(|| format!("failed to create export directory {}", out_dir.display()))?;

    let share_code_path = out_dir.join(format!("{safe_slug}.pob2.txt"));
    fs::write(&share_code_path, format!("{share_code}\n"))
        .with_context(|| format!("failed to write share code {}", share_code_path.display()))?;

    let mut staged_files = Vec::with_capacity(artifacts.len());
    let mut written_build_paths = Vec::with_capacity(artifacts.len());
    let mut all_warnings: Vec<ExportWarning> = Vec::new();

    for (artifact_idx, mut artifact) in artifacts.into_iter().enumerate() {
        if let Some(notes) = opts.live_notes.as_ref() {
            apply_live_notes_to_build(&mut artifact.serialized.build, notes);
            artifact.serialized.json = serde_json::to_string_pretty(&artifact.serialized.build)
                .context("failed to serialize .build with live notes")?;
        }
        validate_ggg_build(&artifact.serialized.build).with_context(|| {
            format!(
                "internal error: emitted .build `{}` failed §2.6 schema validation",
                artifact.filename
            )
        })?;

        let file_path = out_dir.join(&artifact.filename);
        fs::write(&file_path, format!("{}\n", artifact.serialized.json))
            .with_context(|| format!("failed to write {}", file_path.display()))?;

        let b = &artifact.serialized.build;
        let passives_count = b.passives.as_ref().map_or(0, Vec::len);
        let skills_count = b.skills.as_ref().map_or(0, Vec::len);
        let inventory_slots_count = b.inventory_slots.as_ref().map_or(0, Vec::len);
        let warnings_count = artifact.serialized.warnings.len();

        all_warnings.extend(artifact.serialized.warnings);
        written_build_paths.push(file_path.clone());

        let spirit_disabled = match opts.staging_mode {
            StagingMode::PerMilestone => spirit_disabled_per_stage
                .get(artifact_idx)
                .cloned()
                .unwrap_or_default(),
            StagingMode::UnifiedLevelInterval => {
                let mut seen = Vec::new();
                for name in spirit_disabled_per_stage.iter().flatten() {
                    if !seen.contains(name) {
                        seen.push(name.clone());
                    }
                }
                seen
            }
        };

        staged_files.push(ExportedBuildFile {
            filename: artifact.filename,
            path: file_path.display().to_string(),
            milestone: artifact.milestone,
            level: artifact.level,
            source: artifact.source,
            tree_legal: artifact.tree_validation.legal,
            tree_violations: artifact.tree_validation.violations,
            passives_count,
            skills_count,
            inventory_slots_count,
            warnings_count,
            spirit_disabled,
        });
    }

    let install_report = if opts.install {
        let resolved = resolve_build_planner_dir(paths, opts.install_dir.as_deref())?;
        Some(install_build_files(
            &resolved,
            &written_build_paths,
            opts.create,
        )?)
    } else {
        None
    };

    Ok(ExportReport {
        input: source,
        input_format,
        slug,
        target_milestone,
        staging_mode: opts.staging_mode,
        upstream,
        out_dir: out_dir.display().to_string(),
        share_code_path: share_code_path.display().to_string(),
        share_code,
        staged_files,
        warnings: all_warnings,
        install: install_report,
    })
}
