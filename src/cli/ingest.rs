use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Result;
use clap::Args;

use crate::config::WorkspacePaths;
use crate::ingest::{IngestOptions, IngestReport, run_ingest};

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
        "  gamedata:   {} gems, {} supports, {} skills, {} uniques, {} bases, {} mods, {} quests, {} config, {} slots",
        r.counts.gems,
        r.counts.supports,
        r.counts.skills,
        r.counts.uniques,
        r.counts.bases,
        r.counts.mods,
        r.counts.quest_rewards,
        r.counts.config_options,
        r.counts.inventory_slots,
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
