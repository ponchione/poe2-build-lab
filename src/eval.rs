use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::buildspec::{
    BuildSpec, MilestoneContext, QUEST_REWARD_CHECKBOXES, buildspec_to_xml, decode_share_code,
    xml_to_buildspec,
};
use crate::config::{VendorLock, WorkspacePaths};
use crate::pob::{
    ConfigValue, CoverageReport, EvalOutput, HelloFrame, LoadResult, OutputScalar, PobSupervisor,
    SkillDpsEntry,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputFormat {
    BuildSpecToml,
    BuildSpecJson,
    Pob2Xml,
    ShareCode,
}

impl InputFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BuildSpecToml => "buildspec_toml",
            Self::BuildSpecJson => "buildspec_json",
            Self::Pob2Xml => "pob2_xml",
            Self::ShareCode => "share_code",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpstreamPins {
    pub pob2_rev: String,
    pub skilltree_rev: String,
    pub luajit_rev: String,
    pub luautf8_rev: String,
}

impl UpstreamPins {
    pub fn from_lock(lock: &VendorLock) -> Self {
        Self {
            pob2_rev: lock.pob2.rev.clone(),
            skilltree_rev: lock.skilltree.rev.clone(),
            luajit_rev: lock.luajit.rev.clone(),
            luautf8_rev: lock.luautf8.rev.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ResolvedBuildInput {
    pub source: String,
    pub format: InputFormat,
    pub milestone: Option<String>,
    pub xml: String,
    pub spec: Option<BuildSpec>,
}

#[derive(Debug, Clone, Default)]
pub struct EvalOptions {
    pub milestone: Option<String>,
    pub weapon_set: Option<u8>,
    pub main_socket_group: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CharacterSummary {
    pub class_name: String,
    pub class_internal_id: Option<i32>,
    pub ascend_name: String,
    pub ascend_internal_id: String,
    pub level: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalTimings {
    pub load_ms: u64,
    pub eval_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvalReport {
    pub input: String,
    pub input_format: InputFormat,
    pub milestone: Option<String>,
    pub upstream: UpstreamPins,
    pub worker: HelloFrame,
    pub state_id: u64,
    pub character: CharacterSummary,
    pub weapon_set: u8,
    pub main_socket_group: usize,
    pub outputs: BTreeMap<String, OutputScalar>,
    pub non_finite_outputs: BTreeMap<String, String>,
    pub skill_dps: Vec<SkillDpsEntry>,
    pub minion_outputs: Option<BTreeMap<String, OutputScalar>>,
    pub non_default_config: BTreeMap<String, ConfigValue>,
    pub warnings: Vec<String>,
    pub coverage: CoverageReport,
    pub timings_ms: EvalTimings,
}

impl EvalReport {
    pub fn get_f64(&self, key: &str) -> Option<f64> {
        if let Some(v) = self.outputs.get(key).and_then(OutputScalar::as_f64) {
            return Some(v);
        }
        match self.non_finite_outputs.get(key).map(String::as_str) {
            Some("inf") => Some(f64::INFINITY),
            Some("-inf") => Some(f64::NEG_INFINITY),
            Some("nan") => Some(f64::NAN),
            _ => None,
        }
    }
}

/// Resolve a CLI or API build input (`spec.toml`, `spec.json`, `.xml`, file containing a share
/// code, raw inline XML, or raw PoB2 share code) into PoB2 XML ready for `PobSupervisor::load_xml`.
pub fn resolve_build_input(
    input: &str,
    milestone: Option<&str>,
) -> Result<ResolvedBuildInput> {
    let trimmed_input = input.trim();
    if trimmed_input.is_empty() {
        bail!("build input is empty");
    }

    let path = Path::new(trimmed_input);
    if path.is_file() {
        let source = path.display().to_string();
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase());

        match ext.as_deref() {
            Some("toml") => {
                let spec = BuildSpec::load_with_milestone(path, milestone)
                    .with_context(|| format!("failed to load TOML BuildSpec from {source}"))?;
                return render_buildspec_input(source, InputFormat::BuildSpecToml, spec, milestone);
            }
            Some("json") => {
                let spec = BuildSpec::load_with_milestone(path, milestone)
                    .with_context(|| format!("failed to load JSON BuildSpec from {source}"))?;
                return render_buildspec_input(source, InputFormat::BuildSpecJson, spec, milestone);
            }
            Some("xml") => {
                let raw_xml = fs::read_to_string(path)
                    .with_context(|| format!("failed to read XML file {source}"))?;
                return resolve_xml_text(source, InputFormat::Pob2Xml, raw_xml, milestone);
            }
            _ => {
                let raw = fs::read_to_string(path)
                    .with_context(|| format!("failed to read build file {source}"))?;
                let trimmed = raw.trim();
                if trimmed.starts_with('<') {
                    return resolve_xml_text(source, InputFormat::Pob2Xml, raw, milestone);
                }
                if trimmed.starts_with('{') {
                    let spec = BuildSpec::load_with_milestone(path, milestone)
                        .with_context(|| format!("failed to parse JSON BuildSpec from {source}"))?;
                    return render_buildspec_input(
                        source,
                        InputFormat::BuildSpecJson,
                        spec,
                        milestone,
                    );
                }
                if let Ok(decoded_xml) = decode_share_code(trimmed)
                    && decoded_xml.trim_start().starts_with('<')
                {
                    return resolve_xml_text(
                        source,
                        InputFormat::ShareCode,
                        decoded_xml,
                        milestone,
                    );
                }
                if let Ok(spec) = BuildSpec::load_with_milestone(path, milestone) {
                    return render_buildspec_input(
                        source,
                        InputFormat::BuildSpecToml,
                        spec,
                        milestone,
                    );
                }
                bail!(
                    "could not recognize {source} as a BuildSpec (.toml/.json), PoB2 XML, or PoB2 share code"
                );
            }
        }
    }

    // Not an existing file: accept inline XML or raw PoB2 share code.
    if trimmed_input.starts_with('<') {
        return resolve_xml_text(
            "<inline_xml>".to_string(),
            InputFormat::Pob2Xml,
            trimmed_input.to_string(),
            milestone,
        );
    }

    if let Ok(decoded_xml) = decode_share_code(trimmed_input)
        && decoded_xml.trim_start().starts_with('<')
    {
        return resolve_xml_text(
            "<share_code>".to_string(),
            InputFormat::ShareCode,
            decoded_xml,
            milestone,
        );
    }

    bail!(
        "input `{trimmed_input}` is not an existing file and could not be decoded as a PoB2 share code"
    )
}

fn render_buildspec_input(
    source: String,
    format: InputFormat,
    spec: BuildSpec,
    milestone_override: Option<&str>,
) -> Result<ResolvedBuildInput> {
    let effective_milestone = milestone_override
        .unwrap_or(spec.meta.milestone.as_str())
        .to_string();
    let ctx = MilestoneContext::for_milestone(&effective_milestone)
        .with_context(|| format!("invalid milestone `{effective_milestone}`"))?;
    let xml = buildspec_to_xml(&spec, &ctx)
        .with_context(|| format!("failed to render PoB2 XML for {source}"))?;
    Ok(ResolvedBuildInput {
        source,
        format,
        milestone: Some(effective_milestone),
        xml,
        spec: Some(spec),
    })
}

fn resolve_xml_text(
    source: String,
    format: InputFormat,
    raw_xml: String,
    milestone_override: Option<&str>,
) -> Result<ResolvedBuildInput> {
    if let Some(m) = milestone_override {
        let ctx = MilestoneContext::for_milestone(m)
            .with_context(|| format!("invalid milestone `{m}`"))?;
        let mut parsed = xml_to_buildspec(&raw_xml)
            .with_context(|| format!("failed to parse PoB2 XML from {source} to apply milestone `{m}`"))?;
        parsed.meta.milestone = m.to_string();
        // Strip milestone-owned config keys so the requested MilestoneContext takes effect cleanly.
        parsed.config.remove("resistancePenalty");
        parsed.config.remove("enemyIsBoss");
        for &(_, quest_key) in QUEST_REWARD_CHECKBOXES {
            parsed.config.remove(quest_key);
        }
        let xml = buildspec_to_xml(&parsed, &ctx)
            .with_context(|| format!("failed to render milestone `{m}` XML for {source}"))?;
        Ok(ResolvedBuildInput {
            source,
            format,
            milestone: Some(m.to_string()),
            xml,
            spec: Some(parsed),
        })
    } else {
        Ok(ResolvedBuildInput {
            source,
            format,
            milestone: None,
            xml: raw_xml,
            spec: None,
        })
    }
}

/// Evaluate a resolved or raw build input against an already-running [`PobSupervisor`].
///
/// Fails loudly with [`crate::pob::WorkerError::AppliedStateMismatch`] if PoB2 silently drops
/// passives, leaves attributes unassigned, fails to resolve gems, or fails to equip items (§6.2).
pub fn evaluate_with_supervisor(
    paths: &WorkspacePaths,
    sup: &mut PobSupervisor,
    input: &str,
    opts: &EvalOptions,
) -> Result<EvalReport> {
    if let Some(ws) = opts.weapon_set
        && !(1..=3).contains(&ws)
    {
        bail!("invalid weapon set {ws} (expected 1, 2, or 3)");
    }

    let lock = paths.load_vendor_lock()?;
    let upstream = UpstreamPins::from_lock(&lock);
    let resolved = resolve_build_input(input, opts.milestone.as_deref())?;

    let load_start = Instant::now();
    let loaded: LoadResult = sup.load_xml(&resolved.xml)?;
    let load_ms = load_start.elapsed().as_millis() as u64;

    let eval_start = Instant::now();
    let eval: EvalOutput = sup.eval(opts.weapon_set, opts.main_socket_group)?;
    let eval_ms = eval_start.elapsed().as_millis() as u64;

    let worker = sup
        .boot_info()
        .map(|b| b.hello.clone())
        .unwrap_or(HelloFrame {
            event: "hello".to_string(),
            tree_version: String::new(),
            luajit_version: String::new(),
            pob2_version: String::new(),
        });

    let applied = loaded.applied_state;
    Ok(EvalReport {
        input: resolved.source,
        input_format: resolved.format,
        milestone: resolved.milestone,
        upstream,
        worker,
        state_id: eval.state_id,
        character: CharacterSummary {
            class_name: applied.class_name,
            class_internal_id: applied.class_internal_id,
            ascend_name: applied.ascend_name,
            ascend_internal_id: applied.ascend_internal_id,
            level: applied.level,
        },
        weapon_set: eval.weapon_set,
        main_socket_group: eval.main_socket_group,
        outputs: eval.outputs,
        non_finite_outputs: eval.non_finite_outputs,
        skill_dps: eval.skill_dps,
        minion_outputs: eval.minion_outputs,
        non_default_config: applied.non_default_config,
        warnings: eval.warnings,
        coverage: eval.coverage,
        timings_ms: EvalTimings { load_ms, eval_ms },
    })
}

/// Spawn a [`PobSupervisor`], evaluate a single build input, and shut the worker down cleanly.
pub fn evaluate_input(
    paths: &WorkspacePaths,
    input: &str,
    opts: &EvalOptions,
    boot_timeout: Duration,
    request_timeout: Duration,
) -> Result<EvalReport> {
    let mut sup = PobSupervisor::new(paths.clone(), boot_timeout, request_timeout)?;
    let res = evaluate_with_supervisor(paths, &mut sup, input, opts);
    let _ = sup.shutdown();
    res
}
