use std::process::ExitCode;
use std::time::Duration;

use anyhow::Result;
use clap::{Args, Subcommand};

use crate::character::{
    SaveSnapshotOptions, SaveSnapshotReport, SnapshotDiffOptions, SnapshotDiffReport,
    SnapshotListReport, diff_snapshots, list_snapshots, save_snapshot,
};
use crate::config::WorkspacePaths;
use crate::copilot::MetricDelta;

#[derive(Debug, Args)]
pub struct SnapshotArgs {
    #[command(subcommand)]
    pub command: SnapshotSubcommand,
}

#[derive(Debug, Subcommand)]
pub enum SnapshotSubcommand {
    /// Save an immutable live character snapshot and update builds/<slug>/live.toml
    Save(SnapshotSaveArgs),
    /// List saved character snapshots from builds/<slug>/snapshots/index.jsonl
    List(SnapshotListArgs),
    /// Evaluate two character specs/snapshots and diff DPS, EHP, Max Hit, Spirit, passives, gems, and slots
    Diff(SnapshotDiffArgs),
}

#[derive(Debug, Args)]
pub struct SnapshotSaveArgs {
    /// Target character slug (defaults to POE2LAB_CHAR or builds/.active)
    #[arg(long = "char")]
    pub char_slug: Option<String>,

    /// Source build input: path to spec.toml / .json / .xml, share code, or '-' for stdin
    #[arg(long, conflicts_with = "clipboard")]
    pub from: Option<String>,

    /// Read PoB2 share code or XML from the Windows clipboard via WSL2
    #[arg(long, conflicts_with = "from")]
    pub clipboard: bool,

    /// Optional note attached to this snapshot entry
    #[arg(long)]
    pub note: Option<String>,

    /// Timeout in seconds waiting for worker boot
    #[arg(long, default_value_t = 30)]
    pub boot_timeout_secs: u64,

    /// Timeout in seconds per worker RPC request
    #[arg(long, default_value_t = 30)]
    pub request_timeout_secs: u64,
}

#[derive(Debug, Args)]
pub struct SnapshotListArgs {
    /// Target character slug (defaults to POE2LAB_CHAR or builds/.active)
    #[arg(long = "char")]
    pub char_slug: Option<String>,
}

#[derive(Debug, Args)]
pub struct SnapshotDiffArgs {
    /// Target character slug (defaults to POE2LAB_CHAR or builds/.active)
    #[arg(long = "char")]
    pub char_slug: Option<String>,

    /// Baseline build/snapshot (`live`, `planned`, snapshot ID, or path; defaults to `live`)
    #[arg(long)]
    pub from: Option<String>,

    /// Target build/snapshot (`planned`, `live`, snapshot ID, or path; defaults to `planned`)
    #[arg(long)]
    pub to: Option<String>,

    /// Optional milestone override applied to both builds (act1..act6, early-maps, endgame)
    #[arg(long)]
    pub milestone: Option<String>,

    /// Timeout in seconds waiting for worker boot
    #[arg(long, default_value_t = 30)]
    pub boot_timeout_secs: u64,

    /// Timeout in seconds per worker RPC request
    #[arg(long, default_value_t = 30)]
    pub request_timeout_secs: u64,
}

pub fn run(paths: &WorkspacePaths, args: SnapshotArgs, json_output: bool) -> Result<ExitCode> {
    match args.command {
        SnapshotSubcommand::Save(save_args) => {
            let report = save_snapshot(
                paths,
                &SaveSnapshotOptions {
                    char_slug: save_args.char_slug,
                    from: save_args.from,
                    raw_text: None,
                    clipboard: save_args.clipboard,
                    note: save_args.note,
                },
                Duration::from_secs(save_args.boot_timeout_secs),
                Duration::from_secs(save_args.request_timeout_secs),
            )?;
            if json_output {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print_save_pretty(&report);
            }
        }
        SnapshotSubcommand::List(list_args) => {
            let report = list_snapshots(paths, list_args.char_slug.as_deref())?;
            if json_output {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print_list_pretty(&report);
            }
        }
        SnapshotSubcommand::Diff(diff_args) => {
            let report = diff_snapshots(
                paths,
                &SnapshotDiffOptions {
                    char_slug: diff_args.char_slug,
                    from: diff_args.from,
                    to: diff_args.to,
                    milestone: diff_args.milestone,
                },
                Duration::from_secs(diff_args.boot_timeout_secs),
                Duration::from_secs(diff_args.request_timeout_secs),
            )?;
            if json_output {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print_diff_pretty(&report);
            }
        }
    }

    Ok(ExitCode::SUCCESS)
}

fn print_save_pretty(r: &SaveSnapshotReport) {
    let e = &r.entry;
    println!(
        "poe2lab snapshot save: {} for '{}' (Lv {} {}, milestone={}, passives={}, skills={}, items={})",
        e.id,
        r.slug,
        e.level,
        e.class,
        e.milestone,
        e.passive_count,
        e.skill_group_count,
        e.item_count
    );
    println!("  snapshot:   {}", e.path);
    println!("  live spec:  {}", r.live_spec_path);
    if r.character_level_updated {
        println!(
            "  character:  current_level updated to {}",
            r.character.current_level
        );
    }
    if let Some(note) = &e.note {
        println!("  note:       {note}");
    }
}

fn print_list_pretty(r: &SnapshotListReport) {
    println!(
        "poe2lab snapshot list: '{}' ({} snapshot(s), live={})",
        r.slug,
        r.snapshots.len(),
        r.live_exists
    );
    for s in &r.snapshots {
        let asc = s.ascendancy.as_deref().unwrap_or("Unascended");
        let note = s
            .note
            .as_deref()
            .map(|n| format!(" — {n}"))
            .unwrap_or_default();
        println!(
            "  {:<10} {}  Lv {:<3} {} / {} [ms={}, passives={}, skills={}, items={}]{}",
            s.id,
            s.timestamp_utc,
            s.level,
            s.class,
            asc,
            s.milestone,
            s.passive_count,
            s.skill_group_count,
            s.item_count,
            note
        );
    }
}

fn print_diff_pretty(r: &SnapshotDiffReport) {
    println!(
        "poe2lab snapshot diff: {} -> {} (char={})",
        r.from_label,
        r.to_label,
        r.slug.as_deref().unwrap_or("explicit")
    );
    println!(
        "  from:       Lv {} {} / {} (ms={}, {})",
        r.from_level,
        r.from_class,
        if r.from_ascendancy.is_empty() {
            "Unascended"
        } else {
            &r.from_ascendancy
        },
        r.from_milestone.as_deref().unwrap_or("raw"),
        r.from_input
    );
    println!(
        "  to:         Lv {} {} / {} (ms={}, {})",
        r.to_level,
        r.to_class,
        if r.to_ascendancy.is_empty() {
            "Unascended"
        } else {
            &r.to_ascendancy
        },
        r.to_milestone.as_deref().unwrap_or("raw"),
        r.to_input
    );
    println!(
        "  DPS:        FullDPS {}  CombinedDPS {}  TotalDPS {}",
        fmt_delta(&r.dps.full_dps, 1),
        fmt_delta(&r.dps.combined_dps, 1),
        fmt_delta(&r.dps.total_dps, 1)
    );
    println!(
        "  Pools/EHP:  EHP {}  Life {}  ES {}  Mana {}  SpiritUnres {}",
        fmt_delta(&r.max_hits.total_ehp, 0),
        fmt_delta(&r.max_hits.life, 0),
        fmt_delta(&r.max_hits.energy_shield, 0),
        fmt_delta(&r.spirit.mana, 0),
        fmt_delta(&r.spirit.spirit_unreserved, 0),
    );
    println!(
        "  MaxHit:     Phys {}  Fire {}  Cold {}  Light {}  Chaos {}",
        fmt_delta(&r.max_hits.physical, 0),
        fmt_delta(&r.max_hits.fire, 0),
        fmt_delta(&r.max_hits.cold, 0),
        fmt_delta(&r.max_hits.lightning, 0),
        fmt_delta(&r.max_hits.chaos, 0),
    );
    println!(
        "  passives:   {} -> {} (+{} added, -{} removed, {} moved)",
        r.passives.from_count,
        r.passives.to_count,
        r.passives.added.len(),
        r.passives.removed.len(),
        r.passives.moved.len()
    );
    for p in r.passives.added.iter().take(12) {
        println!("    + [{}] {} (ws={})", p.id, p.name, p.alloc_mode);
    }
    if r.passives.added.len() > 12 {
        println!("    ... ({} more added)", r.passives.added.len() - 12);
    }
    for p in r.passives.removed.iter().take(12) {
        println!("    - [{}] {} (ws={})", p.id, p.name, p.alloc_mode);
    }
    if r.passives.removed.len() > 12 {
        println!("    ... ({} more removed)", r.passives.removed.len() - 12);
    }
    println!(
        "  gems:       +{} added, -{} removed, {} changed",
        r.gems.added.len(),
        r.gems.removed.len(),
        r.gems.changed.len()
    );
    println!("  item slots: {} slot diff(s)", r.item_slots.len());
    for s in &r.item_slots {
        println!(
            "    - [{}] {:?}: {} -> {}",
            s.slot,
            s.kind,
            s.from_item.as_deref().unwrap_or("(empty)"),
            s.to_item.as_deref().unwrap_or("(empty)")
        );
    }
}

fn fmt_delta(m: &MetricDelta, decimals: usize) -> String {
    if m.candidate.is_infinite() {
        return "inf".to_string();
    }
    match m.pct {
        Some(pct) => format!(
            "{:.decimals$}->{:.decimals$} ({:+.decimals$}, {:+.1}%)",
            m.base, m.candidate, m.delta, pct
        ),
        None => format!(
            "{:.decimals$}->{:.decimals$} ({:+.decimals$})",
            m.base, m.candidate, m.delta
        ),
    }
}
