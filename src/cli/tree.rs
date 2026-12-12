use std::fs;
use std::path::Path;
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::Args;
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, MilestoneContext, decode_share_code, xml_to_buildspec};
use crate::config::WorkspacePaths;
use crate::eval::{InputFormat, UpstreamPins};
use crate::tree::{EngineTreeGrants, PassiveGraph, TreeValidationReport, validate_tree};

#[derive(Debug, Args)]
pub struct CheckTreeArgs {
    /// Build input: path to spec.toml / spec.json / PoB2 .xml, or a PoB2 share code
    pub spec: String,

    /// Milestone checkpoint context (act1, act3, act6, early-maps, endgame).
    /// Defaults to spec.meta.milestone (or endgame for raw XML / share codes).
    #[arg(long)]
    pub milestone: Option<String>,

    /// Disable §6.4 Rule 3 strict_ws_pool check (m <= max(0, level - 1 + E - C))
    #[arg(long)]
    pub no_strict_ws_pool: bool,
}

/// Top-level JSON report emitted by `poe2lab check-tree <spec> [--milestone M] --json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckTreeCliReport {
    pub input: String,
    pub input_format: InputFormat,
    pub upstream: UpstreamPins,
    pub engine_grants: EngineTreeGrants,
    #[serde(flatten)]
    pub report: TreeValidationReport,
}

pub fn run_check_tree(
    paths: &WorkspacePaths,
    args: CheckTreeArgs,
    json_output: bool,
) -> Result<ExitCode> {
    let lock = paths.load_vendor_lock()?;
    let upstream = UpstreamPins::from_lock(&lock);
    let graph = PassiveGraph::load_from_workspace(paths)?;

    let (source, input_format, spec) =
        load_buildspec_for_tree_check(&args.spec, args.milestone.as_deref())?;

    let effective_milestone = args
        .milestone
        .as_deref()
        .or_else(|| {
            let m = spec.meta.milestone.trim();
            if m.is_empty() { None } else { Some(m) }
        })
        .unwrap_or("endgame");

    let milestone_ctx = MilestoneContext::for_milestone(effective_milestone)
        .with_context(|| format!("invalid milestone '{effective_milestone}'"))?;

    let engine_grants =
        EngineTreeGrants::infer_from_tree_with_strict(&graph, &spec, !args.no_strict_ws_pool);
    let report = validate_tree(&graph, &spec, &milestone_ctx, &engine_grants);
    let legal = report.legal;

    let cli_report = CheckTreeCliReport {
        input: source,
        input_format,
        upstream,
        engine_grants,
        report,
    };

    if json_output {
        println!("{}", serde_json::to_string_pretty(&cli_report)?);
    } else {
        print_check_tree_pretty(&cli_report);
    }

    if legal {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::FAILURE)
    }
}

/// Loads a `BuildSpec` directly without rendering XML first, so specs with structural or tree
/// legality faults (conflicting weapon sets, unknown class, etc.) still reach `validate_tree`
/// and report structured violation codes.
fn load_buildspec_for_tree_check(
    input: &str,
    milestone: Option<&str>,
) -> Result<(String, InputFormat, BuildSpec)> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        bail!("build input is empty");
    }

    let path = Path::new(trimmed);
    if path.is_file() {
        let source = path.display().to_string();
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase());

        return match ext.as_deref() {
            Some("toml") => {
                let spec = BuildSpec::load_with_milestone(path, milestone)
                    .with_context(|| format!("failed to load TOML BuildSpec from {source}"))?;
                Ok((source, InputFormat::BuildSpecToml, spec))
            }
            Some("json") => {
                let spec = BuildSpec::load_with_milestone(path, milestone)
                    .with_context(|| format!("failed to load JSON BuildSpec from {source}"))?;
                Ok((source, InputFormat::BuildSpecJson, spec))
            }
            Some("xml") => {
                let raw_xml = fs::read_to_string(path)
                    .with_context(|| format!("failed to read XML file {source}"))?;
                let mut spec = xml_to_buildspec(&raw_xml)
                    .with_context(|| format!("failed to parse PoB2 XML from {source}"))?;
                if let Some(m) = milestone {
                    spec.meta.milestone = m.to_string();
                }
                Ok((source, InputFormat::Pob2Xml, spec))
            }
            _ => {
                let raw = fs::read_to_string(path)
                    .with_context(|| format!("failed to read build file {source}"))?;
                let raw_trimmed = raw.trim();
                if raw_trimmed.starts_with('<') {
                    let mut spec = xml_to_buildspec(&raw)
                        .with_context(|| format!("failed to parse PoB2 XML from {source}"))?;
                    if let Some(m) = milestone {
                        spec.meta.milestone = m.to_string();
                    }
                    return Ok((source, InputFormat::Pob2Xml, spec));
                }
                if raw_trimmed.starts_with('{') {
                    let spec = BuildSpec::load_with_milestone(path, milestone)
                        .with_context(|| format!("failed to parse JSON BuildSpec from {source}"))?;
                    return Ok((source, InputFormat::BuildSpecJson, spec));
                }
                if let Ok(decoded_xml) = decode_share_code(raw_trimmed)
                    && decoded_xml.trim_start().starts_with('<')
                {
                    let mut spec = xml_to_buildspec(&decoded_xml)
                        .with_context(|| format!("failed to parse decoded share code from {source}"))?;
                    if let Some(m) = milestone {
                        spec.meta.milestone = m.to_string();
                    }
                    return Ok((source, InputFormat::ShareCode, spec));
                }
                if let Ok(spec) = BuildSpec::load_with_milestone(path, milestone) {
                    return Ok((source, InputFormat::BuildSpecToml, spec));
                }
                bail!(
                    "could not recognize {source} as a BuildSpec (.toml/.json), PoB2 XML, or PoB2 share code"
                );
            }
        };
    }

    if trimmed.starts_with('<') {
        let mut spec = xml_to_buildspec(trimmed).context("failed to parse inline PoB2 XML")?;
        if let Some(m) = milestone {
            spec.meta.milestone = m.to_string();
        }
        return Ok(("<inline_xml>".to_string(), InputFormat::Pob2Xml, spec));
    }

    if let Ok(decoded_xml) = decode_share_code(trimmed)
        && decoded_xml.trim_start().starts_with('<')
    {
        let mut spec = xml_to_buildspec(&decoded_xml)
            .context("failed to parse PoB2 XML decoded from share code")?;
        if let Some(m) = milestone {
            spec.meta.milestone = m.to_string();
        }
        return Ok(("<share_code>".to_string(), InputFormat::ShareCode, spec));
    }

    bail!(
        "input '{trimmed}' is not an existing file and could not be decoded as a PoB2 share code"
    )
}

fn print_check_tree_pretty(cli: &CheckTreeCliReport) {
    let r = &cli.report;
    let badge = if r.legal { "LEGAL" } else { "ILLEGAL" };
    let asc = if r.ascendancy.is_empty() {
        "Unascended"
    } else {
        r.ascendancy.as_str()
    };
    println!(
        "poe2lab check-tree: {badge} (Level {} {} / {}, milestone={})",
        r.budget.level, r.class, asc, r.milestone
    );
    println!(
        "  input:      {} ({})",
        cli.input,
        cli.input_format.as_str()
    );
    println!(
        "  points:     total={}/{} (set0={}, ws1={}, ws2={}, ws3={}, max_ws={}, ws_cap={})",
        r.budget.total_points_used,
        r.budget.total_points_cap,
        r.budget.main_set0_used,
        r.budget.weapon_set_1_used,
        r.budget.weapon_set_2_used,
        r.budget.weapon_set_3_used,
        r.budget.max_weapon_set_used,
        r.budget.weapon_set_cap
    );
    println!(
        "  grants:     Q={}, E={}, C={}, strict_ws_pool={} (set0_cap={}), additional_ws={}",
        r.budget.quest_ws_points,
        r.budget.extra_points,
        r.budget.converted_ws_points,
        r.budget.strict_ws_pool,
        r.budget.strict_main_set0_cap,
        r.budget.additional_weapon_set
    );
    println!(
        "  ascendancy: {}/{} (free={}, multiple_choice_options={})",
        r.budget.ascendancy_points_used,
        r.budget.ascendancy_points_cap,
        r.budget.free_nodes_allocated,
        r.budget.multiple_choice_options_allocated
    );
    if r.violations.is_empty() {
        println!("  violations: none");
    } else {
        println!("  violations ({}):", r.violations.len());
        for v in &r.violations {
            let nodes_suffix = if v.node_ids.is_empty() {
                String::new()
            } else {
                format!(" nodes={:?}", v.node_ids)
            };
            println!(
                "    - [Rule {} | {}]{} {}",
                v.rule,
                v.code.as_str(),
                nodes_suffix,
                v.message
            );
        }
    }
}
