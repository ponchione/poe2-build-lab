use std::process::ExitCode;
use std::str::FromStr;

use anyhow::{Context, Result, bail};
use clap::Args;

use super::{SpecTargetArgs, StrictWsPoolArgs, WorkerTimeoutArgs, emit};
use crate::character::{resolve_live_spec_target, resolve_spec_target};
use crate::config::WorkspacePaths;
use crate::optimizer::{
    AttrChoice, NodeAdd, NodePatch, WhatIfOptions, WhatIfReport, WhatIfRow, run_what_if_service,
};

#[derive(Debug, Args)]
pub struct WhatIfArgs {
    #[command(flatten)]
    pub target: SpecTargetArgs,

    /// Use the character's live.toml at its current milestone instead of spec.toml
    #[arg(long)]
    pub live: bool,

    /// Milestone checkpoint context (act1..act6, early-maps, endgame)
    #[arg(long)]
    pub milestone: Option<String>,

    /// Guardrail profile override (balanced, relaxed, active)
    #[arg(long, value_parser = ["balanced", "relaxed", "active"])]
    pub profile: Option<String>,

    /// Passive node ID to remove (repeatable)
    #[arg(long = "remove")]
    pub remove: Vec<u32>,

    /// Passive node to add as ID[@WS][:str|dex|int][#VARIANT] (repeatable)
    #[arg(long = "add")]
    pub add: Vec<String>,

    /// Score removing every removable main-tree branch
    #[arg(long)]
    pub explain: bool,

    /// Largest branch explain mode considers
    #[arg(long, default_value_t = 14)]
    pub max_branch_nodes: usize,

    #[command(flatten)]
    pub strict_ws: StrictWsPoolArgs,

    #[command(flatten)]
    pub timeouts: WorkerTimeoutArgs,
}

fn parse_add_spec(raw: &str) -> Result<NodeAdd> {
    let trimmed = raw.trim();
    let (rest, variant_effect_id) = match trimmed.split_once('#') {
        Some((head, v)) => (
            head,
            Some(
                v.parse::<u32>()
                    .with_context(|| format!("invalid variant effect id '{v}' in '{raw}'"))?,
            ),
        ),
        None => (trimmed, None),
    };
    let (rest, attribute) = match rest.split_once(':') {
        Some((head, a)) => (head, Some(AttrChoice::from_str(a)?)),
        None => (rest, None),
    };
    let (id_str, weapon_set) = match rest.split_once('@') {
        Some((head, ws)) => {
            let parsed = ws
                .parse::<u8>()
                .with_context(|| format!("invalid weapon set '{ws}' in '{raw}'"))?;
            if parsed > 3 {
                bail!("invalid weapon set {parsed} in '{raw}' (expected 0..=3)");
            }
            (head, parsed)
        }
        None => (rest, 0),
    };
    let id = id_str
        .parse::<u32>()
        .with_context(|| format!("invalid node id '{id_str}' in '{raw}'"))?;
    Ok(NodeAdd {
        id,
        weapon_set,
        attribute,
        variant_effect_id,
    })
}

pub fn run(paths: &WorkspacePaths, args: WhatIfArgs, json_output: bool) -> Result<ExitCode> {
    if args.live && args.target.spec.is_some() {
        bail!("cannot specify both '--live' and positional spec");
    }
    let target = if args.live {
        resolve_live_spec_target(
            paths,
            args.target.spec.as_deref(),
            args.target.char_slug.as_deref(),
        )?
    } else {
        resolve_spec_target(
            paths,
            args.target.spec.as_deref(),
            args.target.char_slug.as_deref(),
        )?
    };
    let add = args
        .add
        .iter()
        .map(|s| parse_add_spec(s))
        .collect::<Result<Vec<_>>>()?;
    let mut patches = Vec::new();
    if !add.is_empty() || !args.remove.is_empty() {
        patches.push(NodePatch {
            label: None,
            add,
            remove: args.remove,
        });
    }
    let (boot_timeout, request_timeout) = args.timeouts.durations();
    let opts = WhatIfOptions {
        milestone: args.milestone.or(target.default_milestone),
        profile: args.profile.or(target.default_profile),
        strict_ws_pool: args.strict_ws.enabled(),
        patches,
        explain: args.explain,
        max_branch_nodes: args.max_branch_nodes,
    };
    let report = run_what_if_service(paths, &target.input, &opts, boot_timeout, request_timeout)?;
    emit(&report, json_output, print_pretty)?;
    Ok(ExitCode::SUCCESS)
}

fn format_row(row: &WhatIfRow) -> String {
    let mut parts = vec![
        format!("{:+} pts", row.points),
        format!("dps {:+.2}%", row.dps_pct),
        format!("ehp {:+.2}%", row.ehp_pct),
    ];
    for (k, [v, r]) in &row.attrs {
        parts.push(format!("{k} {v}/{r}"));
    }
    if !row.warnings.is_empty() {
        parts.push(format!("warn {}", row.warnings.len()));
    }
    for (k, v) in &row.terms {
        parts.push(format!("{k} {v:+.3}"));
    }
    if !row.legal {
        parts.push("ILLEGAL".to_string());
    }
    if row.breaks {
        parts.push("BREAKS".to_string());
    }
    let mut ids = row.add.clone();
    ids.extend(row.remove.iter().copied());
    ids.extend(row.cascade.iter().copied());
    let id_text = ids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
    let title = if let Some(label) = &row.label {
        label.clone()
    } else if !row.names.is_empty() {
        row.names.join(", ")
    } else {
        "patch".to_string()
    };
    parts.push(format!("{title} [{id_text}]"));
    parts.join("  ")
}

fn print_pretty(r: &WhatIfReport) {
    println!(
        "poe2lab what-if: {} ({}/{}, ws={}, {}/{} pts, FullDPS={:.1}, TotalEHP={:.1}, feasible={})",
        r.input,
        r.milestone,
        r.profile,
        r.weapon_set,
        r.base.points,
        r.base.points_cap,
        r.base.full_dps,
        r.base.total_ehp,
        r.base.feasible
    );
    for row in &r.patches {
        println!("{}", format_row(row));
    }
    for row in &r.branches {
        println!("{}", format_row(row));
    }
}
