use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Result;
use clap::Args;

use crate::config::WorkspacePaths;
use crate::guardrails::MilestonesFile;
use crate::synergy::radar::{DEFAULT_LEAGUE, RadarOptions, RadarReport, run_radar};
use crate::synergy::{SynergyOptions, SynergyReport, query_synergies_with_act_filter};

#[derive(Debug, Args)]
pub struct SynergyArgs {
    /// Mechanic term or saved query ID (e.g. bleed, poison, freeze, armour-break, frenzy-charge, thorns, stealth).
    /// When omitted, runs all saved SQLite/FTS5 synergy queries and surfaces diverse top verified pairs.
    #[arg(long)]
    pub mechanic: Option<String>,

    /// Filter synergy candidates to entities available by the target milestone (act1..act6, early-maps, endgame)
    #[arg(long)]
    pub milestone: Option<String>,

    /// Include entities whose PoB2 coverage is partial, none, or no_lines (defaults strictly to full coverage)
    #[arg(long)]
    pub include_unverified: bool,

    /// Maximum number of ranked enabler↔payoff synergy pairs to return
    #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(u32).range(1..))]
    pub limit: u32,

    /// Override SQLite index database path (defaults to data/poe2.db)
    #[arg(long)]
    pub db: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct RadarArgs {
    /// Target PoE 2 league name (defaults to Softcore Trade "Conquerors of Wraeclast")
    #[arg(long, default_value = DEFAULT_LEAGUE)]
    pub league: String,

    /// Filter or cross-reference a skill gem, support, class, or ascendancy name
    #[arg(long)]
    pub skill: Option<String>,

    /// Filter or cross-reference a unique item or exchange item name
    #[arg(long)]
    pub unique: Option<String>,

    /// Force offline mode without performing HTTP requests even when built with `--features radar-live`
    #[arg(long)]
    pub offline: bool,

    /// Load a local JSON snapshot bundle for deterministic offline inspection
    #[arg(long)]
    pub snapshot: Option<PathBuf>,

    /// Bypass local file cache when running live poe.ninja requests
    #[arg(long)]
    pub no_cache: bool,

    /// Override poe.ninja base URL (for testing or local proxy)
    #[arg(long)]
    pub base_url: Option<String>,

    /// HTTP request timeout in seconds for live poe.ninja queries
    #[arg(long, default_value_t = 10, value_parser = clap::value_parser!(u64).range(1..))]
    pub timeout_secs: u64,

    /// Override SQLite index database path used for local entity cross-referencing (defaults to data/poe2.db)
    #[arg(long)]
    pub db: Option<PathBuf>,
}

pub fn run_synergy(
    paths: &WorkspacePaths,
    args: SynergyArgs,
    json_output: bool,
) -> Result<ExitCode> {
    let db = super::open_index_db(paths, args.db)?;
    let act_filter = args
        .milestone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|m| {
            let milestones = MilestonesFile::load_from_workspace(paths)?;
            Ok::<_, anyhow::Error>(milestones.get(m)?.to_act_filter())
        })
        .transpose()?;
    let report = query_synergies_with_act_filter(
        &db,
        &SynergyOptions {
            mechanic: args.mechanic,
            include_unverified: args.include_unverified,
            limit: args.limit as usize,
        },
        act_filter.as_ref(),
    )?;

    if json_output {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_synergy_pretty(&report);
    }

    Ok(ExitCode::SUCCESS)
}

pub fn run_radar_cli(
    paths: &WorkspacePaths,
    args: RadarArgs,
    json_output: bool,
) -> Result<ExitCode> {
    let report = run_radar(
        paths,
        &RadarOptions {
            league: args.league,
            skill: args.skill,
            unique: args.unique,
            offline: args.offline,
            base_url: args.base_url,
            timeout_secs: args.timeout_secs,
            cache_dir: None,
            no_cache: args.no_cache,
            snapshot: args.snapshot,
            db_path: args.db,
        },
    )?;

    if json_output {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_radar_pretty(&report);
    }

    Ok(ExitCode::SUCCESS)
}

fn print_synergy_pretty(r: &SynergyReport) {
    let scope_label = r.mechanic_query.as_deref().unwrap_or("all saved mechanics");
    let cov_mode = if r.include_unverified {
        "including unverified"
    } else {
        "full PoB2 coverage only"
    };
    println!(
        "poe2lab synergy: {} ({}, returned={}/{} of {} pairs)",
        scope_label, cov_mode, r.total_returned, r.limit, r.total_pairs_found
    );
    if let Some(ref fts) = r.fts_expr {
        println!("  fts5:       {fts}");
    }
    if r.filtered_unverified.total_filtered > 0 {
        println!(
            "  filtered:   {} unverified candidate(s) hidden (partial={}, none={}, no_lines={}; pass --include-unverified to inspect)",
            r.filtered_unverified.total_filtered,
            r.filtered_unverified.partial_count,
            r.filtered_unverified.none_count,
            r.filtered_unverified.no_lines_count
        );
    }

    if r.pairs.is_empty() {
        println!("  (no enabler↔payoff pairs matched under current coverage filter)");
    } else {
        for pair in &r.pairs {
            let badge = if pair.verified {
                "VERIFIED"
            } else {
                "UNVERIFIED"
            };
            let en_scope = if pair.enabler.scope.is_empty() {
                String::new()
            } else {
                format!(" [{}]", pair.enabler.scope)
            };
            let py_scope = if pair.payoff.scope.is_empty() {
                String::new()
            } else {
                format!(" [{}]", pair.payoff.scope)
            };
            println!(
                "  {}. [{} | {} | score={:.2}] {} ({}){} -> {} ({}){}",
                pair.rank,
                pair.mechanic,
                badge,
                pair.score,
                pair.enabler.name,
                pair.enabler.category,
                en_scope,
                pair.payoff.name,
                pair.payoff.category,
                py_scope
            );
            println!(
                "       enabler: {}:{} | cov={} (f={}/p={}/n={})",
                pair.enabler.kind,
                pair.enabler.id,
                pair.enabler.coverage_status.as_str(),
                pair.enabler.coverage_counts.full,
                pair.enabler.coverage_counts.partial,
                pair.enabler.coverage_counts.none
            );
            if let Some(line) = pair.enabler.matched_lines.first() {
                for sub in line.lines().take(2) {
                    println!("         - {sub}");
                }
            }
            println!(
                "       payoff:  {}:{} | cov={} (f={}/p={}/n={})",
                pair.payoff.kind,
                pair.payoff.id,
                pair.payoff.coverage_status.as_str(),
                pair.payoff.coverage_counts.full,
                pair.payoff.coverage_counts.partial,
                pair.payoff.coverage_counts.none
            );
            if let Some(line) = pair.payoff.matched_lines.first() {
                for sub in line.lines().take(2) {
                    println!("         - {sub}");
                }
            }
            if !pair.shared_tags.is_empty() || !pair.shared_terms.is_empty() {
                println!(
                    "       overlap: tags=[{}] terms=[{}]{}",
                    pair.shared_tags.join(", "),
                    pair.shared_terms.join(", "),
                    match pair.direct_support_compatible {
                        Some(true) => " | support_compatible=yes",
                        Some(false) => " | support_compatible=cross-skill",
                        None => "",
                    }
                );
            }
            if let Some(ref warn) = pair.coverage_warning {
                println!("       WARNING: {warn}");
            }
        }
    }

    if !r.filtered_unverified.sample_excluded.is_empty() {
        let names: Vec<String> = r
            .filtered_unverified
            .sample_excluded
            .iter()
            .take(5)
            .map(|e| format!("{} [{}|{}]", e.name, e.category, e.coverage_status.as_str()))
            .collect();
        println!("  excluded sample: {}", names.join(", "));
    }
}

fn print_radar_pretty(r: &RadarReport) {
    println!(
        "poe2lab radar: league={:?} status={} (live_feature={})",
        r.league,
        r.status.as_str(),
        r.live_feature_enabled
    );
    if let Some(ref s) = r.skill_query {
        println!("  skill filter:  {s}");
    }
    if let Some(ref u) = r.unique_query {
        println!("  unique filter: {u}");
    }

    if r.local_matches.db_available {
        if !r.local_matches.skill_matches.is_empty() {
            println!("  local index skill/ascendancy matches:");
            for m in &r.local_matches.skill_matches {
                println!(
                    "    - [{}] {} (id={}) | coverage={} (f={}/p={}/n={})",
                    m.kind,
                    m.name,
                    m.id,
                    m.coverage_status.as_str(),
                    m.coverage_counts.full,
                    m.coverage_counts.partial,
                    m.coverage_counts.none
                );
            }
        }
        if !r.local_matches.unique_matches.is_empty() {
            println!("  local index unique matches:");
            for m in &r.local_matches.unique_matches {
                println!(
                    "    - [unique] {} (id={}) | coverage={} (f={}/p={}/n={})",
                    m.name,
                    m.id,
                    m.coverage_status.as_str(),
                    m.coverage_counts.full,
                    m.coverage_counts.partial,
                    m.coverage_counts.none
                );
            }
        }
    } else {
        println!("  local index:   data/poe2.db not found (run 'poe2lab ingest')");
    }

    if let Some(ref ladder) = r.build_ladder {
        println!(
            "  ladder ({}, source={}): {} characters (hardcore={}, frozen={})",
            ladder.league_name,
            ladder.source,
            ladder.total_characters,
            ladder.hardcore,
            ladder.frozen
        );
        for c in ladder.class_distribution.iter().take(10) {
            println!(
                "    - {:<20} {:>5.2}% ({})",
                c.class_name, c.percentage, c.rarity_tier
            );
        }
    }

    if let Some(ref econ) = r.economy {
        println!(
            "  economy (source={}, primary={}, unique_pricing={}): rates={:?}",
            econ.source, econ.primary_currency, econ.unique_pricing_status, econ.rates
        );
        for item in econ.matched_items.iter().take(10) {
            println!(
                "    - [{}] {}: {:.4} {} (ex={:?}, chaos={:?})",
                item.category,
                item.name,
                item.primary_value,
                item.primary_currency,
                item.exalted_value,
                item.chaos_value
            );
        }
    }

    for w in &r.warnings {
        println!("  note/warning:  {w}");
    }
}
