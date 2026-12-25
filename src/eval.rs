use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::buildspec::{
    LoadedBuildSpec, buildspec_to_xml, decode_share_code, load_buildspec_input,
};
use crate::config::WorkspacePaths;
use crate::guardrails::types::detect_staged_channel_dps_from_eval;
pub use crate::pob::headline::{AttributeRequirements, CoverageHeadline, SkillDpsHeadline};
use crate::pob::headline::{HEADLINE_SOURCE_KEYS, HeadlineStats, ReportDetail};
use crate::pob::{
    ConfigValue, CoverageReport, EvalOutput, HelloFrame, LoadResult, OutputScalar, PobSupervisor,
    SkillDpsEntry,
};

pub use crate::buildspec::InputFormat;
pub use crate::config::UpstreamPins;

#[derive(Debug, Clone)]
pub struct ResolvedBuildInput {
    pub source: String,
    pub format: InputFormat,
    pub milestone: Option<String>,
    pub xml: String,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minion_non_finite_outputs: Option<BTreeMap<String, String>>,
    pub non_default_config: BTreeMap<String, ConfigValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_channel_dps: Option<f64>,
    pub warnings: Vec<String>,
    pub coverage: CoverageReport,
    pub timings_ms: EvalTimings,
}

#[derive(Debug, Clone, Serialize)]
pub struct EvalHeadlineReport {
    pub detail: ReportDetail,
    pub input: String,
    pub input_format: InputFormat,
    pub milestone: Option<String>,
    pub state_id: u64,
    pub character: CharacterSummary,
    pub weapon_set: u8,
    pub main_socket_group: usize,
    pub headline: HeadlineStats,
    pub requirements: AttributeRequirements,
    pub mana_cost_per_sec: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effective_channel_dps: Option<f64>,
    pub skill_dps: Vec<SkillDpsHeadline>,
    pub coverage: CoverageHeadline,
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub non_finite: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub outputs: BTreeMap<String, Option<OutputScalar>>,
}

impl EvalReport {
    pub fn get_f64(&self, key: &str) -> Option<f64> {
        crate::pob::protocol::lookup_output_f64(&self.outputs, &self.non_finite_outputs, key)
    }

    pub fn headline(&self, extra_outputs: &[String]) -> EvalHeadlineReport {
        let (out, nf) = (&self.outputs, &self.non_finite_outputs);
        let non_finite = HEADLINE_SOURCE_KEYS
            .iter()
            .filter(|k| nf.contains_key(**k))
            .map(|k| (*k).to_string())
            .collect();
        let get_extra = |k: &String| {
            out.get(k)
                .cloned()
                .or_else(|| nf.get(k).cloned().map(OutputScalar::String))
        };
        let outputs = extra_outputs
            .iter()
            .map(|k| (k.clone(), get_extra(k)))
            .collect();
        EvalHeadlineReport {
            detail: ReportDetail::Headline,
            input: self.input.clone(),
            input_format: self.input_format,
            milestone: self.milestone.clone(),
            state_id: self.state_id,
            character: self.character.clone(),
            weapon_set: self.weapon_set,
            main_socket_group: self.main_socket_group,
            headline: HeadlineStats::from_outputs(out),
            requirements: AttributeRequirements::from_outputs(out),
            mana_cost_per_sec: out
                .get("ManaPerSecondCost")
                .and_then(OutputScalar::as_f64)
                .filter(|v| v.is_finite()),
            effective_channel_dps: self.effective_channel_dps,
            skill_dps: SkillDpsHeadline::from_entries(&self.skill_dps),
            coverage: CoverageHeadline::from_coverage(&self.coverage),
            warnings: self.warnings.clone(),
            non_finite,
            outputs,
        }
    }
}

fn validate_weapon_set(weapon_set: Option<u8>) -> Result<()> {
    if let Some(ws) = weapon_set
        && !(1..=3).contains(&ws)
    {
        bail!("invalid weapon set {ws} (expected 1, 2, or 3)");
    }
    Ok(())
}

fn resolve_loaded_xml<'a>(
    loaded: &'a LoadedBuildSpec,
    explicit_milestone: Option<&str>,
) -> Result<(Option<String>, Cow<'a, str>)> {
    let is_xml_or_code = matches!(loaded.format, InputFormat::Pob2Xml | InputFormat::ShareCode);
    if is_xml_or_code
        && explicit_milestone.is_none()
        && let Some(raw_xml) = loaded.raw_xml.as_deref()
    {
        return Ok((None, Cow::Borrowed(raw_xml)));
    }
    let xml = buildspec_to_xml(&loaded.spec, &loaded.milestone_context).with_context(|| {
        format!(
            "failed to render milestone `{}` PoB2 XML for {}",
            loaded.milestone, loaded.source
        )
    })?;
    Ok((Some(loaded.milestone.clone()), Cow::Owned(xml)))
}

fn is_pob2_xml(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with('<') && trimmed.contains("<PathOfBuilding2")
}

fn try_parse_xml_or_share_code(
    raw: &str,
    xml_source: &str,
    code_source: &str,
) -> Option<ResolvedBuildInput> {
    let trimmed = raw.trim();
    if is_pob2_xml(trimmed) {
        return Some(ResolvedBuildInput {
            source: xml_source.to_string(),
            format: InputFormat::Pob2Xml,
            milestone: None,
            xml: raw.to_string(),
        });
    }
    if trimmed.starts_with('{') {
        return None;
    }
    if let Ok(decoded_xml) = decode_share_code(trimmed)
        && is_pob2_xml(&decoded_xml)
    {
        return Some(ResolvedBuildInput {
            source: code_source.to_string(),
            format: InputFormat::ShareCode,
            milestone: None,
            xml: decoded_xml,
        });
    }
    None
}

/// Resolve a CLI or API build input (`spec.toml`, `spec.json`, `.xml`, file containing a share
/// code, raw inline XML, or raw PoB2 share code) into PoB2 XML ready for `PobSupervisor::load_xml`,
/// loading `profiles/milestones.toml` from `paths` (or auto-discovered workspace when `paths` is `None`).
/// XML and share codes with no `milestone` override are returned as written, without parsing a spec.
pub fn resolve_build_input_in_workspace(
    input: &str,
    milestone: Option<&str>,
    paths: Option<&WorkspacePaths>,
) -> Result<ResolvedBuildInput> {
    if milestone.is_none()
        && let Some(raw) = try_resolve_raw_xml_fast(input)?
    {
        return Ok(raw);
    }
    let loaded = load_buildspec_input(input, milestone, paths)?;
    let (resolved_milestone, xml) = resolve_loaded_xml(&loaded, milestone)?;
    let xml = xml.into_owned();
    Ok(ResolvedBuildInput {
        source: loaded.source,
        format: loaded.format,
        milestone: resolved_milestone,
        xml,
    })
}

fn try_resolve_raw_xml_fast(input: &str) -> Result<Option<ResolvedBuildInput>> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }

    let path = Path::new(trimmed);
    if path.is_file() {
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .map(str::to_ascii_lowercase);
        return match ext.as_deref() {
            Some("toml" | "json") => Ok(None),
            Some("xml") => {
                let source = path.display().to_string();
                let raw_xml = fs::read_to_string(path)
                    .with_context(|| format!("failed to read XML file {source}"))?;
                if !raw_xml.contains("<PathOfBuilding2") {
                    return Ok(None);
                }
                Ok(Some(ResolvedBuildInput {
                    source,
                    format: InputFormat::Pob2Xml,
                    milestone: None,
                    xml: raw_xml,
                }))
            }
            _ => {
                let source = path.display().to_string();
                let raw = fs::read_to_string(path)
                    .with_context(|| format!("failed to read build file {source}"))?;
                Ok(try_parse_xml_or_share_code(&raw, &source, &source))
            }
        };
    }

    Ok(try_parse_xml_or_share_code(
        trimmed,
        "<inline_xml>",
        "<share_code>",
    ))
}

/// Evaluate a pre-loaded [`LoadedBuildSpec`] against an already-running [`PobSupervisor`],
/// avoiding redundant disk reads, XML parsing, and `vendor.lock` reloads.
pub fn evaluate_loaded_with_supervisor(
    sup: &mut PobSupervisor,
    loaded: &LoadedBuildSpec,
    upstream: &UpstreamPins,
    opts: &EvalOptions,
) -> Result<EvalReport> {
    validate_weapon_set(opts.weapon_set)?;
    let (milestone, xml) = resolve_loaded_xml(loaded, opts.milestone.as_deref())?;
    evaluate_xml_with_supervisor(
        sup,
        loaded.source.clone(),
        loaded.format,
        milestone,
        &xml,
        upstream.clone(),
        opts,
    )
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
    validate_weapon_set(opts.weapon_set)?;

    let lock = paths.load_vendor_lock()?;
    let upstream = UpstreamPins::from_lock(&lock);
    let resolved = resolve_build_input_in_workspace(input, opts.milestone.as_deref(), Some(paths))?;

    evaluate_xml_with_supervisor(
        sup,
        resolved.source,
        resolved.format,
        resolved.milestone,
        &resolved.xml,
        upstream,
        opts,
    )
}

fn evaluate_xml_with_supervisor(
    sup: &mut PobSupervisor,
    source: String,
    format: InputFormat,
    milestone: Option<String>,
    xml: &str,
    upstream: UpstreamPins,
    opts: &EvalOptions,
) -> Result<EvalReport> {
    let load_start = Instant::now();
    let loaded: LoadResult = sup.ensure_loaded_xml(xml)?;
    let load_ms = load_start.elapsed().as_millis() as u64;

    let eval_start = Instant::now();
    let eval: EvalOutput = sup.eval(opts.weapon_set, opts.main_socket_group)?;
    let eval_ms = eval_start.elapsed().as_millis() as u64;

    let worker = sup
        .boot_info()
        .map(|b| b.hello.clone())
        .unwrap_or_else(HelloFrame::empty_hello);

    let staged_diag = detect_staged_channel_dps_from_eval(&eval);
    let effective_channel_dps = staged_diag.map(|d| d.effective_channel_dps);
    let mut warnings = eval.warnings;
    if let Some(diag) = staged_diag {
        warnings.push(format!(
            "STAGED_CHANNEL_DPS_INFLATED: {}",
            diag.warning_message()
        ));
    }

    let applied = loaded.applied_state;
    Ok(EvalReport {
        input: source,
        input_format: format,
        milestone,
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
        minion_non_finite_outputs: eval.minion_non_finite_outputs,
        non_default_config: applied.non_default_config,
        effective_channel_dps,
        warnings,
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
