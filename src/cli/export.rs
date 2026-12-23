use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Result;
use clap::Args;

use super::{SpecTargetArgs, StrictWsPoolArgs, emit, short_rev};
use crate::character::{character_dir, resolve_spec_target};
use crate::config::WorkspacePaths;
use crate::export::{
    ExportOptions, ExportReport, FilterExportOptions, FilterExportReport, StagingMode,
    run_export_with_legality, run_filter_export,
};

#[derive(Debug, Args)]
pub struct ExportArgs {
    #[command(flatten)]
    pub target: SpecTargetArgs,

    /// Override output directory (defaults to builds/<slug>/export/)
    #[arg(long)]
    pub out: Option<PathBuf>,

    /// Copy exported .build files to the Windows BuildPlanner directory via /mnt/c
    #[arg(long)]
    pub install: bool,

    /// Allow --install to create the BuildPlanner directory if it does not exist yet
    #[arg(long)]
    pub create: bool,

    /// Explicitly override the target BuildPlanner directory used by --install
    #[arg(long)]
    pub install_dir: Option<PathBuf>,

    /// Stage only specific milestone(s) (repeatable: act1..act6, early-maps, endgame)
    #[arg(long = "milestone")]
    pub milestones: Vec<String>,

    /// Emit a single unified .build file using level_interval spans instead of one file per milestone
    #[arg(long)]
    pub unified_level_interval: bool,

    /// Optional reference URL written into the GGG .build `link` field
    #[arg(long)]
    pub link: Option<String>,

    #[command(flatten)]
    pub strict_ws: StrictWsPoolArgs,

    /// Allow writing local export files for builds with illegal passive trees (never allowed with --install)
    #[arg(long)]
    pub allow_illegal: bool,

    /// Generate a build-tailored Path of Exile 2 `.filter` loot filter instead of `.build` files
    #[arg(long)]
    pub filter: bool,
}

pub fn run(paths: &WorkspacePaths, args: ExportArgs, json_output: bool) -> Result<ExitCode> {
    let target = resolve_spec_target(
        paths,
        args.target.spec.as_deref(),
        args.target.char_slug.as_deref(),
    )?;
    let default_out = target
        .slug
        .as_deref()
        .map(|slug| Ok::<_, anyhow::Error>(character_dir(paths, slug)?.join("export")))
        .transpose()?;
    if args.filter {
        let fopts = FilterExportOptions {
            out_dir: args.out.or(default_out),
            milestone: args
                .milestones
                .first()
                .cloned()
                .or(target.default_milestone),
            level_override: target.character.as_ref().map(|c| c.current_level),
            install: args.install,
            create: args.create,
            install_dir: args.install_dir,
            gear_targets: Vec::new(),
        };
        let report = run_filter_export(paths, &target.input, target.slug.as_deref(), &fopts)?;
        emit(&report, json_output, print_filter_pretty)?;
        return Ok(ExitCode::SUCCESS);
    }
    let opts = ExportOptions {
        out_dir: args.out.or(default_out),
        milestones: (!args.milestones.is_empty()).then_some(args.milestones),
        staging_mode: if args.unified_level_interval {
            StagingMode::UnifiedLevelInterval
        } else {
            StagingMode::PerMilestone
        },
        install: args.install,
        create: args.create,
        install_dir: args.install_dir,
        link: args.link,
        strict_ws_pool: args.strict_ws.enabled(),
        live_notes: None,
    };

    let report = run_export_with_legality(paths, &target.input, &opts, args.allow_illegal)?;
    emit(&report, json_output, print_export_pretty)?;
    Ok(ExitCode::SUCCESS)
}

fn print_export_pretty(r: &ExportReport) {
    println!(
        "poe2lab export: {} (target_milestone={}, mode={:?})",
        r.slug, r.target_milestone, r.staging_mode
    );
    println!("  input:      {} ({})", r.input, r.input_format.as_str());
    println!(
        "  upstream:   pob2={} skilltree={}",
        short_rev(&r.upstream.pob2_rev),
        short_rev(&r.upstream.skilltree_rev)
    );
    println!("  out_dir:    {}", r.out_dir);
    println!(
        "  share_code: {} ({} chars)",
        r.share_code_path,
        r.share_code.len()
    );
    println!("  staged ({}):", r.staged_files.len());
    for file in &r.staged_files {
        println!(
            "    - {} [{} Lv {}, tree={}, passives={}, skills={}, slots={}, warnings={}{}]",
            file.filename,
            file.milestone,
            file.level,
            if file.tree_legal { "LEGAL" } else { "ILLEGAL" },
            file.passives_count,
            file.skills_count,
            file.inventory_slots_count,
            file.warnings_count,
            if file.spirit_disabled.is_empty() {
                String::new()
            } else {
                format!(", spirit_disabled=[{}]", file.spirit_disabled.join(", "))
            }
        );
    }
    if let Some(inst) = &r.install {
        println!(
            "  installed:  {} file(s) -> {} (source={}, created_dir={})",
            inst.installed_files.len(),
            inst.target_dir,
            inst.resolution_source.as_str(),
            inst.created_dir
        );
    }
    if r.warnings.is_empty() {
        println!("  warnings:   none");
    } else {
        println!("  warnings ({}):", r.warnings.len());
        for w in &r.warnings {
            let ms = w.milestone.as_deref().unwrap_or("-");
            println!("    - [{ms} | {:?}] {}", w.code, w.message);
        }
    }
}

fn print_filter_pretty(r: &FilterExportReport) {
    println!(
        "poe2lab export --filter: {} ({}, Lv {})",
        r.slug, r.milestone, r.level
    );
    println!("  output:     {}", r.output_path);
    if let Some(inst) = &r.installed_path {
        println!("  installed:  {inst}");
    }
    println!(
        "  rules:      {} blocks, {} targeted base types (weapons: {}, armour: {})",
        r.rule_blocks_count,
        r.base_types_count,
        if r.weapon_types.is_empty() {
            "any".to_string()
        } else {
            r.weapon_types.join(", ")
        },
        if r.armour_archetypes.is_empty() {
            "any".to_string()
        } else {
            r.armour_archetypes.join(", ")
        },
    );
}
