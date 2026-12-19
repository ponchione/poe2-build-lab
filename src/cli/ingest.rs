use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Result;
use clap::Args;

use crate::config::WorkspacePaths;
use crate::ingest::{
    ExtractAssetsOptions, ExtractAssetsReport, IngestOptions, IngestReport, extract_game_assets,
    run_ingest,
};

#[derive(Debug, Args)]
pub struct ExtractAssetsArgs {
    /// Override local Path of Exile 2 installation directory (auto-discovered from Steam if omitted)
    #[arg(long = "game-dir")]
    pub game_dir: Option<PathBuf>,

    /// Override output directory for extracted WebP icons and manifest (defaults to data/game-assets)
    #[arg(long = "out-dir")]
    pub out_dir: Option<PathBuf>,

    /// Re-decode existing WebP icons even when already cached on disk
    #[arg(long)]
    pub force: bool,
}

pub fn run_extract_assets(
    paths: &WorkspacePaths,
    args: ExtractAssetsArgs,
    json_output: bool,
) -> Result<ExitCode> {
    let report = extract_game_assets(
        paths,
        &ExtractAssetsOptions {
            game_dir: args.game_dir,
            out_dir: args.out_dir,
            force: args.force,
        },
    )?;

    if json_output {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_extract_assets_pretty(&report);
    }
    Ok(ExitCode::SUCCESS)
}

fn print_extract_assets_pretty(r: &ExtractAssetsReport) {
    println!(
        "poe2lab extract-assets: OK -> {} ({}ms)",
        r.out_dir, r.elapsed_ms
    );
    println!(
        "  source:   {} ({} bundle paths)",
        r.source_dir, r.bundle_files_indexed
    );
    println!(
        "  icons:    decoded={} reused={} missing={} failed={} ({:.1} MB written)",
        r.icons_decoded,
        r.icons_reused,
        r.icons_missing,
        r.icons_failed,
        r.bytes_written as f64 / (1024.0 * 1024.0)
    );
    println!(
        "  mappings: {} bases, {} uniques, {} skills, {} supports, {} runes",
        r.bases_mapped, r.uniques_mapped, r.skills_mapped, r.supports_mapped, r.runes_mapped
    );
}

#[derive(Debug, Args)]
pub struct IngestArgs {
    /// Override output SQLite database path (defaults to data/poe2.db)
    #[arg(long)]
    pub db: Option<PathBuf>,

    /// Override curated overlay TOML path (defaults to overlays/patch_1_0.toml)
    #[arg(long)]
    pub overlay: Option<PathBuf>,
}

pub fn run(paths: &WorkspacePaths, args: IngestArgs, json_output: bool) -> Result<ExitCode> {
    let report = run_ingest(
        paths,
        &IngestOptions {
            db_path: args.db,
            overlay_path: args.overlay,
        },
    )?;

    if json_output {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_ingest_pretty(&report);
    }

    Ok(ExitCode::SUCCESS)
}

fn print_ingest_pretty(r: &IngestReport) {
    let p = &r.counts.passives;
    println!(
        "poe2lab ingest: OK -> {} ({}ms: lua={}ms, tree={}ms, sqlite={}ms)",
        r.db_path,
        r.timings_ms.total_ms,
        r.timings_ms.lua_dump_ms,
        r.timings_ms.skilltree_parse_ms,
        r.timings_ms.sqlite_build_ms,
    );
    println!(
        "  upstream:   pob2={} skilltree={} (tree={}, pob2={})",
        &r.upstream.pob2_rev[..r.upstream.pob2_rev.len().min(12)],
        &r.upstream.skilltree_rev[..r.upstream.skilltree_rev.len().min(12)],
        r.upstream.tree_version,
        r.upstream.pob2_version,
    );
    println!(
        "  passives:   {} real ({} notables, {} keystones, {} sockets, {} masteries, {} attrs, {} unlocks, {} blighted, {} recipes)",
        p.total_real,
        p.notables,
        p.keystones,
        p.jewel_sockets,
        p.masteries,
        p.generic_attributes,
        p.unlock_constraints,
        p.blighted,
        p.anoint_recipes,
    );
    println!(
        "  graph:      {} edges, {} class overrides, {} ascendancy overrides, {} ascendancies ({} classes)",
        r.counts.passive_edges,
        p.class_overrides,
        p.ascendancy_overrides,
        r.counts.ascendancies,
        r.counts.playable_classes,
    );
    println!(
        "  gamedata:   {} gems, {} supports, {} skills, {} uniques, {} bases, {} mods, {} quests, {} config, {} slots, {} areas",
        r.counts.gems,
        r.counts.supports,
        r.counts.skills,
        r.counts.uniques,
        r.counts.bases,
        r.counts.mods,
        r.counts.quest_rewards,
        r.counts.config_options,
        r.counts.inventory_slots,
        r.counts.world_areas,
    );
    println!(
        "  coverage:   {} lines (full={}, partial={}, none={}), fts_rows={}",
        r.counts.coverage_total,
        r.counts.coverage_by_status.full,
        r.counts.coverage_by_status.partial,
        r.counts.coverage_by_status.none,
        r.counts.fts_rows,
    );
    println!(
        "  overlay:    {} (sha256={}, applied={}/{}, superseded={})",
        r.overlay.path,
        &r.overlay.sha256[..r.overlay.sha256.len().min(12)],
        r.overlay.applied,
        r.overlay.total_entries,
        r.overlay.superseded,
    );
}
