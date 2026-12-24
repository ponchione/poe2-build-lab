use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::Result;
use clap::Args;

use super::{SpecTargetArgs, StrictWsPoolArgs, emit, short_rev};
use crate::buildspec::load_buildspec_input;
use crate::character::{CharacterProfile, character_dir, live_spec_path, resolve_spec_target};
use crate::config::WorkspacePaths;
use crate::export::{
    ExportOptions, ExportReport, FilterExportOptions, FilterExportReport, FilterStrictness,
    StagingMode, run_export_with_legality, run_filter_export,
};
use crate::optimizer::{GearPlan, GearTarget, SensitivityOptions, run_sensitivity_service};

const WORKER_TIMEOUT: Duration = Duration::from_secs(30);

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

    /// Generate a build-tailored Path of Exile 2 `.filter` loot filter instead of `.build` files.
    /// For a character, upgrades are measured on its live gear unless --milestone picks a stage
    #[arg(long)]
    pub filter: bool,

    /// How much worthless equipment the loot filter hides
    #[arg(long, value_enum, default_value_t, requires = "filter")]
    pub strictness: FilterStrictness,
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
        let live = target.character.as_ref();
        let gear_targets = match live {
            Some(profile) if args.milestones.is_empty() => {
                measure_live_gear(paths, profile, &target.input)?
            }
            _ => Vec::new(),
        };
        let fopts = FilterExportOptions {
            out_dir: args.out.or(default_out),
            milestone: args
                .milestones
                .first()
                .cloned()
                .or_else(|| live.map(|c| c.current_milestone.clone()))
                .or(target.default_milestone),
            level_override: live
                .filter(|_| args.milestones.is_empty())
                .map(|c| c.current_level),
            install: args.install,
            create: args.create,
            install_dir: args.install_dir,
            gear_targets,
            strictness: args.strictness,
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

/// What to look for in each slot, measured on the character's live gear as the Gear tab does.
fn measure_live_gear(
    paths: &WorkspacePaths,
    profile: &CharacterProfile,
    plan_input: &str,
) -> Result<Vec<GearTarget>> {
    let milestone = profile.current_milestone.as_str();
    let plan = GearPlan {
        current: load_buildspec_input(plan_input, Some(milestone), Some(paths))?.spec,
        goal: load_buildspec_input(plan_input, None, Some(paths))?.spec,
    };
    let opts = SensitivityOptions {
        milestone: Some(milestone.to_string()),
        plan: Some(plan),
        ..Default::default()
    };
    let live = live_spec_path(paths, profile)?.display().to_string();
    let report = run_sensitivity_service(paths, &live, &opts, WORKER_TIMEOUT, WORKER_TIMEOUT)?;
    Ok(report.gear_targets)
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
    let filter = &r.filter;
    let or_any = |names: &[String]| match names {
        [] => "any".to_string(),
        names => names.join(", "),
    };
    println!(
        "  rules:      {} blocks, strictness {}, {} equipment bases stand out (weapons: {}, armour: {})",
        filter.rule_blocks_count,
        r.strictness.as_str(),
        filter.base_types_count,
        or_any(&filter.weapon_types),
        or_any(&filter.armour_archetypes),
    );
    println!(
        "  upgrades:   {}",
        if r.measured {
            "measured on the live character"
        } else {
            "taken from the plan's gear types"
        }
    );
    println!("  in game:    Options > Game > Item Filter, then /reloaditemfilter after an update");
}
