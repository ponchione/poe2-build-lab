use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Result;
use clap::Args;

use crate::character::{character_dir, resolve_spec_target};
use crate::config::WorkspacePaths;
use crate::export::{
    ExportOptions, ExportReport, FilterExportOptions, FilterExportReport, StagingMode,
    run_export_with_legality, run_filter_export,
};

#[derive(Debug, Args)]
pub struct ExportArgs {
    /// Build input: path to spec.toml / spec.json / PoB2 .xml, or a PoB2 share code
    /// (omit to use --char, POE2LAB_CHAR, or builds/.active)
    pub spec: Option<String>,

    /// Character profile slug to resolve (overrides POE2LAB_CHAR and builds/.active)
    #[arg(long = "char")]
    pub char_slug: Option<String>,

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

    /// Opt in to §6.4 Rule 3 strict_ws_pool check (m <= level - 1 + E; default: off)
    #[arg(long, conflicts_with = "no_strict_ws_pool")]
    pub strict_ws_pool: bool,

    /// Disable §6.4 Rule 3 strict_ws_pool check (default; kept for backwards compatibility)
    #[arg(long, conflicts_with = "strict_ws_pool")]
    pub no_strict_ws_pool: bool,

    /// Allow writing local export files for builds with illegal passive trees (never allowed with --install)
    #[arg(long)]
    pub allow_illegal: bool,

    /// Generate a build-tailored Path of Exile 2 `.filter` loot filter instead of `.build` files
    #[arg(long)]
    pub filter: bool,
}

pub fn run(paths: &WorkspacePaths, args: ExportArgs, json_output: bool) -> Result<ExitCode> {
    let target = resolve_spec_target(paths, args.spec.as_deref(), args.char_slug.as_deref())?;
    let default_out = match target.slug.as_deref() {
        Some(slug) => Some(character_dir(paths, slug)?.join("export")),
        None => None,
    };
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
        };
        let report = run_filter_export(paths, &target.input, target.slug.as_deref(), &fopts)?;
        if json_output {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            print_filter_pretty(&report);
        }
        return Ok(ExitCode::SUCCESS);
    }
    let opts = ExportOptions {
        out_dir: args.out.or(default_out),
        milestones: if args.milestones.is_empty() {
            None
        } else {
            Some(args.milestones)
        },
        staging_mode: if args.unified_level_interval {
            StagingMode::UnifiedLevelInterval
        } else {
            StagingMode::PerMilestone
        },
        install: args.install,
        create: args.create,
        install_dir: args.install_dir,
        link: args.link,
        strict_ws_pool: args.strict_ws_pool && !args.no_strict_ws_pool,
        live_notes: None,
    };

    let report = run_export_with_legality(paths, &target.input, &opts, args.allow_illegal)?;

    if json_output {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_export_pretty(&report);
    }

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
        &r.upstream.pob2_rev[..r.upstream.pob2_rev.len().min(12)],
        &r.upstream.skilltree_rev[..r.upstream.skilltree_rev.len().min(12)]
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
            "    - {} [{} Lv {}, tree={}, passives={}, skills={}, slots={}, warnings={}]",
            file.filename,
            file.milestone,
            file.level,
            if file.tree_legal { "LEGAL" } else { "ILLEGAL" },
            file.passives_count,
            file.skills_count,
            file.inventory_slots_count,
            file.warnings_count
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
