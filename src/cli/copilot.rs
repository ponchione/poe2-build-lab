use std::path::PathBuf;
use std::process::ExitCode;
use std::str::FromStr;
use std::time::Duration;

use anyhow::Result;
use clap::Args;

use crate::character::resolve_live_spec_target;
use crate::config::WorkspacePaths;
use crate::copilot::{
    DeathDamageKind, DeathDamageType, DeathLogOptions, DeathLogReport, FloorRelevance,
    ItemEvalOptions, ItemEvalReport, MetricDelta, WeaponSetItemDelta, evaluate_item,
    evaluate_item_with_supervisor, flag_level_requirement, read_item_from_clipboard,
    read_item_from_file, read_item_from_stdin, record_death,
};
use crate::pob::PobSupervisor;

#[derive(Debug, Args)]
pub struct ItemEvalArgs {
    /// Build input: path to spec.toml / spec.json / PoB2 .xml, or a PoB2 share code
    /// (omit to use --char, POE2LAB_CHAR, or builds/.active)
    #[arg(long)]
    pub build: Option<String>,

    /// Character profile slug to resolve (overrides POE2LAB_CHAR and builds/.active)
    #[arg(long = "char")]
    pub char_slug: Option<String>,

    /// Path to a file containing raw PoE 2 / PoB2 item text (or `-` for stdin).
    /// When omitted without `--clipboard`, reads item text from stdin.
    #[arg(long, conflicts_with = "clipboard")]
    pub item: Option<PathBuf>,

    /// Read raw item text from the Windows clipboard via WSL2 (`powershell.exe -NoProfile Get-Clipboard`)
    #[arg(long, conflicts_with = "item")]
    pub clipboard: bool,

    /// Explicit PoB2 equipment slot override (e.g. "Helmet", "Ring 2", "Weapon 1 Swap", "Jewel 32671")
    #[arg(long)]
    pub slot: Option<String>,

    /// Milestone checkpoint context override (act1..act6, early-maps, endgame)
    #[arg(long)]
    pub milestone: Option<String>,

    /// Timeout in seconds waiting for worker boot
    #[arg(long, default_value_t = 30)]
    pub boot_timeout_secs: u64,

    /// Timeout in seconds per worker RPC request
    #[arg(long, default_value_t = 30)]
    pub request_timeout_secs: u64,
}

#[derive(Debug, Args)]
pub struct DeathLogArgs {
    /// Build input: path to spec.toml / spec.json / PoB2 .xml, or a PoB2 share code
    /// (omit to use --char, POE2LAB_CHAR, or builds/.active)
    #[arg(long)]
    pub build: Option<String>,

    /// Character profile slug to resolve (overrides POE2LAB_CHAR and builds/.active)
    #[arg(long = "char")]
    pub char_slug: Option<String>,

    /// Fatal damage type (physical, fire, cold, lightning, chaos, elemental, bleed, poison, ignite, freeze, stun, mixed, unknown)
    #[arg(long)]
    pub damage_type: String,

    /// Damage delivery kind (`hit` or `dot`)
    #[arg(long)]
    pub kind: String,

    /// Source of the lethal hit or DoT (e.g. "Pinnacle Boss Slam", "Map Boss Bleed")
    #[arg(long)]
    pub source: String,

    /// Active area/map modifiers (may be repeated or comma/semicolon-separated)
    #[arg(long, allow_hyphen_values = true)]
    pub area_mods: Vec<String>,

    /// Optional free-form notes about the death
    #[arg(long)]
    pub notes: Option<String>,

    /// Guardrail profile override (balanced, relaxed, active)
    #[arg(long, value_parser = ["balanced", "relaxed", "active"])]
    pub profile: Option<String>,

    /// Milestone checkpoint override (act1..act6, early-maps, endgame)
    #[arg(long)]
    pub milestone: Option<String>,

    /// Override build slug used for `builds/<slug>/deaths.jsonl`
    #[arg(long)]
    pub slug: Option<String>,

    /// Optional path to a saved `poe2lab audit --json` report to cross-reference Pass 4 floors
    #[arg(long)]
    pub audit_file: Option<PathBuf>,

    /// Optional override for the output JSONL file path (defaults to `builds/<slug>/deaths.jsonl`)
    #[arg(long)]
    pub log_file: Option<PathBuf>,

    /// Skip live PoB2 Pass 4 evaluation when no cached audit JSON exists (map against profile floors only)
    #[arg(long)]
    pub no_eval: bool,

    /// Timeout in seconds waiting for worker boot
    #[arg(long, default_value_t = 30)]
    pub boot_timeout_secs: u64,

    /// Timeout in seconds per worker RPC request
    #[arg(long, default_value_t = 30)]
    pub request_timeout_secs: u64,
}

pub fn run_item_eval(
    paths: &WorkspacePaths,
    args: ItemEvalArgs,
    json_output: bool,
) -> Result<ExitCode> {
    let target = resolve_live_spec_target(paths, args.build.as_deref(), args.char_slug.as_deref())?;
    let boot_timeout = Duration::from_secs(args.boot_timeout_secs);
    let request_timeout = Duration::from_secs(args.request_timeout_secs);
    let opts = ItemEvalOptions {
        slot: args.slot,
        milestone: args.milestone.or(target.default_milestone),
    };

    let mut report = if args.clipboard {
        let (sup_res, clip_res) = std::thread::scope(|s| {
            let sup_handle =
                s.spawn(|| PobSupervisor::new(paths.clone(), boot_timeout, request_timeout));
            let clip_res = read_item_from_clipboard();
            let sup_res = sup_handle
                .join()
                .map_err(|_| anyhow::anyhow!("PoB2 supervisor boot thread panicked"))
                .and_then(|r| r.map_err(anyhow::Error::from));
            (sup_res, clip_res)
        });
        match (sup_res, clip_res) {
            (Ok(mut sup), Ok((raw_item, item_source))) => {
                let res = evaluate_item_with_supervisor(
                    paths,
                    &mut sup,
                    &target.input,
                    &raw_item,
                    item_source,
                    &opts,
                );
                let _ = sup.shutdown();
                res?
            }
            (Ok(sup), Err(err)) => {
                let _ = sup.shutdown();
                return Err(err);
            }
            (Err(err), _) => return Err(err),
        }
    } else {
        let (raw_item, item_source) = if let Some(path) = args.item.as_deref() {
            read_item_from_file(path)?
        } else {
            read_item_from_stdin()?
        };
        evaluate_item(
            paths,
            &target.input,
            &raw_item,
            item_source,
            &opts,
            boot_timeout,
            request_timeout,
        )?
    };
    if let Some(profile) = &target.character {
        flag_level_requirement(&mut report, profile.current_level);
    }

    if json_output {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_item_eval_pretty(&report);
    }

    Ok(ExitCode::SUCCESS)
}

pub fn run_death_log(
    paths: &WorkspacePaths,
    args: DeathLogArgs,
    json_output: bool,
) -> Result<ExitCode> {
    let target = resolve_live_spec_target(paths, args.build.as_deref(), args.char_slug.as_deref())?;
    let damage_type = DeathDamageType::from_str(&args.damage_type)?;
    let kind = DeathDamageKind::from_str(&args.kind)?;

    let opts = DeathLogOptions {
        build_input: target.input,
        damage_type,
        kind,
        source: args.source,
        area_mods: args.area_mods,
        notes: args.notes,
        profile: args.profile.or(target.default_profile),
        milestone: args.milestone.or(target.default_milestone),
        slug: args.slug.or(target.slug),
        audit_file: args.audit_file,
        log_file: args.log_file,
        no_eval: args.no_eval,
    };

    let report = record_death(
        paths,
        &opts,
        Duration::from_secs(args.boot_timeout_secs),
        Duration::from_secs(args.request_timeout_secs),
    )?;

    if json_output {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_death_log_pretty(&report);
    }

    Ok(ExitCode::SUCCESS)
}

fn print_item_eval_pretty(r: &ItemEvalReport) {
    println!("poe2lab item-eval: {} -> {}", r.item_name, r.resolved_slot);
    println!(
        "  build:      {} ({}, milestone={})",
        r.build_input,
        r.build_format.as_str(),
        r.milestone.as_deref().unwrap_or("raw")
    );
    println!(
        "  upstream:   pob2={} skilltree={} (tree={}, pob2={})",
        &r.upstream.pob2_rev[..r.upstream.pob2_rev.len().min(12)],
        &r.upstream.skilltree_rev[..r.upstream.skilltree_rev.len().min(12)],
        r.worker.tree_version,
        r.worker.pob2_version
    );
    println!(
        "  sets:       {:?} (slot_resolution={:?})",
        r.active_weapon_sets, r.slot_resolution
    );

    for ws in &r.weapon_sets {
        print_ws_delta_pretty(ws);
    }

    for alt in &r.alternate_slot_comparisons {
        println!("  alternate slot: {}", alt.slot);
        for ws in &alt.weapon_sets {
            print_ws_delta_pretty(ws);
        }
    }

    if !r.warnings.is_empty() {
        println!("  WARNINGS:");
        for w in &r.warnings {
            println!("    - {w}");
        }
    }

    if r.has_unparsed_lines {
        println!("  UNPARSED / PARTIAL ITEM LINES (ignored or partially modelled by PoB2):");
        for line in &r.unparsed_lines {
            println!("    - [unparsed] {line}");
        }
        for p in &r.partial_lines {
            println!(
                "    - [partial]  {} (unparsed fragment: {})",
                p.line, p.extra
            );
        }
    } else {
        println!("  coverage:   all item lines fully parsed by PoB2");
    }
}

fn print_ws_delta_pretty(ws: &WeaponSetItemDelta) {
    let replacing = ws.replaced_item.as_deref().unwrap_or("(empty)");
    let active_tag = if ws.evaluated_active {
        " | active-state"
    } else {
        ""
    };
    println!(
        "  [WS {} | Group {} | {} replacing {}{}]",
        ws.weapon_set, ws.main_socket_group, ws.slot, replacing, active_tag
    );
    for w in &ws.warnings {
        println!("    WARNING:    {w}");
    }
    println!(
        "    DPS:        FullDPS {}  CombinedDPS {}  TotalDPS {}  DotDPS {}",
        fmt_delta_pct(&ws.dps.full_dps, 1),
        fmt_delta_pct(&ws.dps.combined_dps, 1),
        fmt_delta_pct(&ws.dps.total_dps, 1),
        fmt_delta_pct(&ws.dps.total_dot_dps, 1),
    );
    println!(
        "    Pools/EHP:  EHP {}  Life {}  ES {}  Armour {}  Evasion {}",
        fmt_delta_pct(&ws.max_hits.total_ehp, 0),
        fmt_delta_signed(&ws.max_hits.life, 0),
        fmt_delta_signed(&ws.max_hits.energy_shield, 0),
        fmt_delta_signed(&ws.max_hits.armour, 0),
        fmt_delta_signed(&ws.max_hits.evasion, 0),
    );
    println!(
        "    MaxHit:     Phys {}  Fire {}  Cold {}  Light {}  Chaos {}",
        fmt_delta_pct(&ws.max_hits.physical, 0),
        fmt_delta_pct(&ws.max_hits.fire, 0),
        fmt_delta_pct(&ws.max_hits.cold, 0),
        fmt_delta_pct(&ws.max_hits.lightning, 0),
        fmt_delta_pct(&ws.max_hits.chaos, 0),
    );
    println!(
        "    Resists:    Fire {} (oc {})  Cold {} (oc {})  Light {} (oc {})  Chaos {} (oc {})",
        fmt_resist_delta(&ws.resists.fire),
        fmt_delta_signed(&ws.resists.fire_overcap, 0),
        fmt_resist_delta(&ws.resists.cold),
        fmt_delta_signed(&ws.resists.cold_overcap, 0),
        fmt_resist_delta(&ws.resists.lightning),
        fmt_delta_signed(&ws.resists.lightning_overcap, 0),
        fmt_resist_delta(&ws.resists.chaos),
        fmt_delta_signed(&ws.resists.chaos_overcap, 0),
    );
    println!(
        "    Attributes: Str {} (req {:.0})  Dex {} (req {:.0})  Int {} (req {:.0}){}",
        fmt_delta_signed(&ws.attributes.str_val, 0),
        ws.attributes.req_str.candidate,
        fmt_delta_signed(&ws.attributes.dex_val, 0),
        ws.attributes.req_dex.candidate,
        fmt_delta_signed(&ws.attributes.int_val, 0),
        ws.attributes.req_int.candidate,
        if ws.attributes.requirements_met_after {
            String::new()
        } else {
            format!("  [UNMET: {}]", ws.attributes.deficits_after.join("; "))
        }
    );
    println!(
        "    Spirit:     Spirit {}  Unreserved {}  ManaUnreserved {}{}",
        fmt_delta_signed(&ws.spirit.spirit, 0),
        fmt_delta_signed(&ws.spirit.spirit_unreserved, 0),
        fmt_delta_signed(&ws.spirit.mana_unreserved, 0),
        if ws.spirit.spirit_deficit_after {
            "  [NEGATIVE SPIRIT!]"
        } else {
            ""
        }
    );
}

fn fmt_delta_signed(m: &MetricDelta, decimals: usize) -> String {
    if m.candidate.is_infinite() {
        return "inf".to_string();
    }
    format!("{:.decimals$} ({:+.decimals$})", m.candidate, m.delta)
}

fn fmt_delta_pct(m: &MetricDelta, decimals: usize) -> String {
    if m.candidate.is_infinite() {
        return "inf".to_string();
    }
    match m.pct {
        Some(pct) => format!(
            "{:.decimals$} ({:+.decimals$}, {:+.1}%)",
            m.candidate, m.delta, pct
        ),
        None => fmt_delta_signed(m, decimals),
    }
}

fn fmt_resist_delta(m: &MetricDelta) -> String {
    format!("{:.0}% ({:+.0}%)", m.candidate, m.delta)
}

fn print_death_log_pretty(r: &DeathLogReport) {
    let e = &r.entry;
    println!(
        "poe2lab death-log: recorded {} {} death for '{}'",
        e.damage_type.as_str(),
        e.kind.as_str(),
        e.build_slug
    );
    println!("  log file:   {}", r.log_path);
    println!(
        "  context:    profile={} milestone={} audit_source={} timestamp={}",
        e.profile, e.milestone, e.audit_source, e.timestamp_utc
    );
    println!("  source:     {}", e.source);
    if !e.area_mods.is_empty() {
        println!("  area mods:  {}", e.area_mods.join("; "));
    }
    if let Some(notes) = &e.notes {
        println!("  notes:      {notes}");
    }
    if !e.area_mod_factors.is_empty() {
        println!("  modifiers:  {}", e.area_mod_factors.join("; "));
    }

    println!("  implicated Pass 4 floors:");
    for f in &e.implicated_floors {
        let rel = match f.relevance {
            FloorRelevance::Primary => "PRIMARY",
            FloorRelevance::Secondary => "SECONDARY",
        };
        let status = match f.floor_passed {
            Some(true) => "PASS",
            Some(false) => "FAIL",
            None => "UNMEASURED",
        };
        let current = f.current_summary.as_deref().unwrap_or("no audit snapshot");
        println!(
            "    - [{rel} | {status}] {} ({}) — floor: {} | current: {}",
            f.layer, f.floor_key, f.floor_requirement, current
        );
        println!("      {}", f.rationale);
    }

    println!("  guidance:   {}", e.recommendation);
    println!(
        "  history:    {} total death(s) logged (by_damage_type={:?}, by_primary_floor={:?})",
        r.history.total_deaths, r.history.by_damage_type, r.history.by_primary_floor
    );
}
