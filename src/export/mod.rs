pub mod filter;
mod filter_rules;
pub mod ggg_build;
mod ggg_item_text;
pub mod install;
pub mod live_notes;
pub mod staging;
#[cfg(test)]
mod tests;

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::buildspec::{buildspec_to_xml, encode_share_code, load_buildspec_input};
use crate::config::WorkspacePaths;
use crate::db::{IndexDb, default_db_path};
use crate::eval::{InputFormat, UpstreamPins};
use crate::guardrails::{
    GuardrailsFile, MilestonesFile, StarterGearProfileFile, has_sibling_milestone_override,
};
use crate::tree::{PassiveGraph, TreeValidationReport, TreeViolation, validate_tree_inferred};

pub use filter::{
    FILTER_DIR_ENV, FilterExportOptions, FilterExportReport, GeneratedBuildFilter,
    generate_build_filter, resolve_poe2_filter_dir, run_filter_export, run_filter_export_with_db,
    validate_filter_syntax,
};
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

/// Run the full M4.1 export pipeline loading workspace resources automatically (overlapping
/// `PassiveGraph` parsing with SQLite `ExportIndex` and profile loading).
pub fn run_export_with_legality(
    paths: &WorkspacePaths,
    spec_input: &str,
    opts: &ExportOptions,
    allow_illegal: bool,
) -> Result<ExportReport> {
    let db_path = default_db_path(paths);
    if !db_path.is_file() {
        anyhow::bail!(
            "mechanics index not found at {}; run `poe2lab ingest` first",
            db_path.display()
        );
    }

    let (graph_res, rest_res) = std::thread::scope(|s| {
        let graph_handle = s.spawn(|| PassiveGraph::load_cached_from_workspace(paths));
        let rest_res = (|| -> Result<_> {
            let db = IndexDb::open_readonly(&db_path)?;
            let idx = ExportIndex::load(&db)?;
            Ok((
                db,
                idx,
                MilestonesFile::load_from_workspace(paths)?,
                GuardrailsFile::load_from_workspace(paths)?,
                StarterGearProfileFile::load_from_workspace(paths)?,
            ))
        })();
        let graph_res = graph_handle
            .join()
            .map_err(|_| anyhow::anyhow!("PassiveGraph loader thread panicked"))
            .and_then(|r| r);
        (graph_res, rest_res)
    });

    let graph = graph_res?;
    let (db, index, milestones, guardrails, starter_profile) = rest_res?;
    let resources = ExportResources {
        db: &db,
        index: &index,
        graph: &graph,
        milestones: &milestones,
        guardrails: &guardrails,
        starter_profile: &starter_profile,
    };
    run_export_with_resources(paths, spec_input, opts, allow_illegal, &resources)
}

/// Run the full M4.1 export pipeline reusing pre-loaded [`ExportResources`].
pub fn run_export_with_resources(
    paths: &WorkspacePaths,
    spec_input: &str,
    opts: &ExportOptions,
    allow_illegal: bool,
    resources: &ExportResources<'_>,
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

    for mut artifact in artifacts {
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

fn enforce_export_tree_legality(
    target_milestone: &str,
    target_tree_validation: &TreeValidationReport,
    staged_specs: &[StagedMilestoneSpec],
    allow_illegal: bool,
    install: bool,
) -> Result<()> {
    let mut illegal_reasons: Vec<String> = Vec::new();
    if !target_tree_validation.legal {
        illegal_reasons.push(format_tree_violations(
            &format!("target milestone '{target_milestone}'"),
            target_tree_validation,
        ));
    }
    for st in staged_specs {
        if !st.tree_validation.legal {
            illegal_reasons.push(format_tree_violations(
                &format!("staged milestone '{}'", st.milestone),
                &st.tree_validation,
            ));
        }
    }

    if illegal_reasons.is_empty() {
        return Ok(());
    }

    let summary = illegal_reasons.join(" | ");
    if install {
        bail!(
            "refusing to --install export with illegal passive tree(s) (disallowed even with --allow-illegal): {summary}"
        );
    }
    if !allow_illegal {
        bail!(
            "refusing to export build with illegal passive tree(s) (pass --allow-illegal to export locally without --install): {summary}"
        );
    }
    Ok(())
}

fn format_tree_violations(label: &str, report: &TreeValidationReport) -> String {
    let details: Vec<String> = report
        .violations
        .iter()
        .map(|v| format!("[Rule {} {}] {}", v.rule, v.code.as_str(), v.message))
        .collect();
    format!(
        "{label} ({} violation(s)): {}",
        report.violations.len(),
        details.join("; ")
    )
}

fn resolve_slug(spec: &crate::buildspec::BuildSpec, base_spec_path: Option<&Path>) -> String {
    let trimmed = spec.meta.slug.trim();
    if !trimmed.is_empty() {
        return trimmed.to_string();
    }
    if let Some(p) = base_spec_path {
        if let Some(stem) = p.file_stem().and_then(|s| s.to_str()).map(str::trim)
            && !stem.is_empty()
            && stem != "spec"
        {
            return stem.to_string();
        }
        if let Some(parent) = p
            .parent()
            .and_then(|d| d.file_name())
            .and_then(|s| s.to_str())
            .map(str::trim)
            && !parent.is_empty()
        {
            return parent.to_string();
        }
    }
    "unnamed-build".to_string()
}
