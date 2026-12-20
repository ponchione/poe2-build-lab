use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Result;
use clap::Args;

use super::{emit, resolve_act_filter};
use crate::config::WorkspacePaths;
use crate::db::{QueryOptions, QueryResponse};
use crate::optimizer::{NodeReport, RunTool, node_report};
use crate::pob::headline::ReportDetail;

#[derive(Debug, Args)]
pub struct QueryArgs {
    /// Search text (quotes preserved; supports uppercase OR/AND and trailing * prefixes)
    #[arg(required = true, num_args = 1..)]
    pub text: Vec<String>,

    /// Filter by entity kind (gem, support, skill, unique, base, mod, passive, ascendancy, quest_reward, inventory_slot, config_option, world_area)
    #[arg(long)]
    pub kind: Option<String>,

    /// Filter by entity scope (e.g. Shadow, Duelist, Witch3b, Item, Charm, Act 1)
    #[arg(long)]
    pub scope: Option<String>,

    /// Filter results to entities available by the target milestone (act1..act6, early-maps, endgame)
    #[arg(long)]
    pub milestone: Option<String>,

    /// Maximum number of ranked hits to return
    #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(u32).range(1..))]
    pub limit: u32,

    /// Override SQLite index database path (defaults to data/poe2.db)
    #[arg(long)]
    pub db: Option<PathBuf>,

    /// JSON detail level for --json: full report (default) or the MCP headline
    #[arg(long, value_enum, default_value_t = ReportDetail::Full)]
    pub detail: ReportDetail,
}

#[derive(Debug, Args)]
pub struct NodeArgs {
    /// Passive node numeric GGG ID or exact name (e.g. 50042, "Manifold Master", "From the Shadows")
    #[arg(required = true, num_args = 1..)]
    pub id_or_name: Vec<String>,

    /// Apply class or ascendancy overridePairs (e.g. Shadow, Duelist, Witch3b, "Abyssal Lich")
    #[arg(long)]
    pub class: Option<String>,

    /// Spec file whose optimizer provenance explains this node
    #[arg(long)]
    pub spec: Option<String>,

    /// Character slug; reads builds/<slug>/spec.toml and its provenance
    #[arg(long = "char")]
    pub char_slug: Option<String>,

    /// Override SQLite index database path (defaults to data/poe2.db)
    #[arg(long)]
    pub db: Option<PathBuf>,
}

pub fn run_query(paths: &WorkspacePaths, args: QueryArgs, json_output: bool) -> Result<ExitCode> {
    let db = super::open_index_db(paths, args.db)?;
    let act_filter = resolve_act_filter(paths, args.milestone.as_deref())?;
    let query_text = args.text.join(" ");
    let response = db.query_with_act_filter(
        &query_text,
        &QueryOptions {
            kind: args.kind,
            scope: args.scope,
            limit: args.limit as usize,
        },
        act_filter.as_ref(),
    )?;
    if json_output && args.detail == ReportDetail::Headline {
        emit(&response.headline(), true, |_| {})?;
    } else {
        emit(&response, json_output, print_query_pretty)?;
    }
    Ok(ExitCode::SUCCESS)
}

pub fn run_node(paths: &WorkspacePaths, args: NodeArgs, json_output: bool) -> Result<ExitCode> {
    let db = super::open_index_db(paths, args.db)?;
    let target = args.id_or_name.join(" ");
    let inspection = db.inspect_node(&target, args.class.as_deref())?;
    let report = node_report(
        paths,
        inspection,
        args.spec.as_deref(),
        args.char_slug.as_deref(),
    )?;
    emit(&report, json_output, print_node_pretty)?;
    Ok(ExitCode::SUCCESS)
}

fn print_query_pretty(r: &QueryResponse) {
    let kind_label = r.kind.as_deref().unwrap_or("all");
    let scope_label = r.scope.as_deref().unwrap_or("all");
    println!(
        "poe2lab query: {:?} (kind={}, scope={}, returned={}/{})",
        r.query, kind_label, scope_label, r.total_returned, r.limit
    );
    if r.hits.is_empty() {
        println!("  (no matches)");
        return;
    }

    for (idx, hit) in r.hits.iter().enumerate() {
        let scope_suffix = if hit.scope.is_empty() {
            String::new()
        } else {
            format!(" [scope={}]", hit.scope)
        };
        println!(
            "  {}. [{}] {} (id={}){} | coverage={} (f={}, p={}, n={}) | score={:.3}",
            idx + 1,
            hit.kind,
            hit.name,
            hit.id,
            scope_suffix,
            hit.coverage_status.as_str(),
            hit.coverage_counts.full,
            hit.coverage_counts.partial,
            hit.coverage_counts.none,
            hit.score
        );
        if !hit.tags.is_empty() {
            println!("       tags: {}", hit.tags.join(", "));
        }
        let mut printed = 0usize;
        let mut total_lines = 0usize;
        for line in &hit.stats {
            for sub in line.lines() {
                total_lines += 1;
                if printed < 4 {
                    println!("       - {sub}");
                    printed += 1;
                }
            }
        }
        if total_lines > printed {
            println!("       ... (+{} more lines)", total_lines - printed);
        }
    }
}

fn print_node_pretty(report: &NodeReport) {
    let n = &report.node;
    let scope_badge = if n.resolved_scope.is_empty() {
        "base".to_string()
    } else {
        format!("override:{}", n.resolved_scope)
    };
    println!(
        "poe2lab node: {} (id={}, kind={}, {})",
        n.name, n.node_id, n.passive_kind, scope_badge
    );

    if let Some(ref asc_id) = n.ascendancy_id {
        println!(
            "  ascendancy: {} ({}, class={})",
            n.ascendancy_name.as_deref().unwrap_or(asc_id),
            asc_id,
            n.ascendancy_class.as_deref().unwrap_or("?")
        );
    }

    if let Some(ref base) = n.base_node {
        println!(
            "  overrides:  base '{}' (override_skill={:?}, scope_kind={:?})",
            base.base_name, base.override_skill, base.scope_kind
        );
    }

    if let Some(gp) = n.granted_passive_points {
        println!("  grants:     +{gp} Passive Points");
    }
    if let Some(wp) = n.weapon_passive_points_granted {
        println!(
            "  weapon_pts: +{wp} Weapon Set Points (passive_points_granted={:?})",
            n.passive_points_granted
        );
    }

    if !n.stats.is_empty() {
        println!("  stats:");
        for s in &n.stats {
            for sub in s.lines() {
                println!("    - {sub}");
            }
        }
    }

    if !n.neighbors.is_empty() {
        let nbrs: Vec<String> = n
            .neighbors
            .iter()
            .map(|nb| format!("{} ({}, {})", nb.node_id, nb.name, nb.passive_kind))
            .collect();
        println!("  neighbors ({}): {}", n.neighbors.len(), nbrs.join("; "));
    } else {
        println!("  neighbors:  none");
    }

    if let Some(ref uc) = n.unlock_constraint {
        let reqs: Vec<String> = uc
            .required_nodes
            .iter()
            .map(|r| match &r.name {
                Some(name) => format!("{} ({})", r.id, name),
                None => format!("{}", r.id),
            })
            .collect();
        println!(
            "  unlock:     ascendancy={:?} nodes=[{}]",
            uc.ascendancy,
            reqs.join(", ")
        );
    }

    if !n.anoint_recipe.is_empty() {
        println!("  anoint:     {}", n.anoint_recipe.join(" + "));
    }

    if !n.variants.is_empty() {
        println!("  variants ({}):", n.variants.len());
        for v in &n.variants {
            let label = v
                .granted_skill_name
                .as_deref()
                .map(|s| format!(" ({s})"))
                .unwrap_or_default();
            println!(
                "    - effect {}{}: coverage={} (f={}, p={}, n={})",
                v.effect_id,
                label,
                v.coverage_status.as_str(),
                v.coverage_counts.full,
                v.coverage_counts.partial,
                v.coverage_counts.none
            );
            for st in &v.stats {
                println!("        * {st}");
            }
        }
    }

    println!(
        "  coverage:   {} (full={}, partial={}, none={}, unknown={}, extra={})",
        n.coverage_status.as_str(),
        n.coverage_counts.full,
        n.coverage_counts.partial,
        n.coverage_counts.none,
        n.coverage_flags.unknown,
        n.coverage_flags.extra
    );
    for line in &n.coverage_lines {
        println!("    [{}] {}", line.status, line.line);
    }

    if !n.available_overrides.is_empty() {
        let scopes: Vec<String> = n
            .available_overrides
            .iter()
            .map(|o| format!("{} -> {}", o.scope, o.name))
            .collect();
        println!("  overrides available: {}", scopes.join(", "));
    }

    if !n.other_matches.is_empty() {
        let others: Vec<String> = n
            .other_matches
            .iter()
            .take(5)
            .map(|m| format!("{} ({}, {})", m.node_id, m.name, m.passive_kind))
            .collect();
        println!(
            "  other exact name matches ({}): {}",
            n.other_matches.len(),
            others.join(", ")
        );
    }

    if let Some(ref prov) = report.provenance {
        println!("  why:        {}", prov.why);
        if let Some(ref r) = prov.run {
            let tool = match r.tool {
                RunTool::Optimize => "optimize",
                RunTool::SolveTree => "solve-tree",
            };
            let verdict = match r.passed {
                Some(true) => "PASS",
                Some(false) => "FAIL",
                None => "not audited",
            };
            let pob2: String = r.pob2_rev.chars().take(12).collect();
            let skilltree: String = r.skilltree_rev.chars().take(12).collect();
            println!(
                "  run:        {tool} seed {}, {} {}, {verdict}; poe2lab {}, pob2 {pob2}, skilltree {skilltree}",
                r.seed, r.milestone, r.profile, r.poe2lab_rev
            );
        }
    }
}
