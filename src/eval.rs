use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, buildspec_to_xml};
use crate::config::{VendorLock, WorkspacePaths};
use crate::guardrails::types::detect_staged_channel_dps_from_eval;
use crate::pob::{
    ConfigValue, CoverageReport, EvalOutput, HelloFrame, LoadResult, OutputScalar, PobSupervisor,
    SkillDpsEntry,
};

pub use crate::buildspec::{InputFormat, LoadedBuildSpec, load_buildspec_input};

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_channel_dps: Option<f64>,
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
/// code, raw inline XML, or raw PoB2 share code) into PoB2 XML ready for `PobSupervisor::load_xml`,
/// loading `profiles/milestones.toml` from `paths` (or auto-discovered workspace when `paths` is `None`).
pub fn resolve_build_input_in_workspace(
    input: &str,
    milestone: Option<&str>,
    paths: Option<&WorkspacePaths>,
) -> Result<ResolvedBuildInput> {
    let loaded = load_buildspec_input(input, milestone, paths)?;
    let is_xml_or_code = matches!(loaded.format, InputFormat::Pob2Xml | InputFormat::ShareCode);

    if is_xml_or_code && milestone.is_none() {
        let raw_xml = loaded
            .raw_xml
            .expect("XML/share-code load always populates raw_xml");
        return Ok(ResolvedBuildInput {
            source: loaded.source,
            format: loaded.format,
            milestone: None,
            xml: raw_xml,
            spec: Some(loaded.spec),
        });
    }

    let xml = buildspec_to_xml(&loaded.spec, &loaded.milestone_context).with_context(|| {
        format!(
            "failed to render milestone `{}` PoB2 XML for {}",
            loaded.milestone, loaded.source
        )
    })?;

    Ok(ResolvedBuildInput {
        source: loaded.source,
        format: loaded.format,
        milestone: Some(loaded.milestone),
        xml,
        spec: Some(loaded.spec),
    })
}

/// Resolve a CLI or API build input (`spec.toml`, `spec.json`, `.xml`, file containing a share
/// code, raw inline XML, or raw PoB2 share code) into PoB2 XML ready for `PobSupervisor::load_xml`.
pub fn resolve_build_input(
    input: &str,
    milestone: Option<&str>,
) -> Result<ResolvedBuildInput> {
    resolve_build_input_in_workspace(input, milestone, None)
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
    let resolved = resolve_build_input_in_workspace(input, opts.milestone.as_deref(), Some(paths))?;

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

    let staged_diag = detect_staged_channel_dps_from_eval(&eval);
    let effective_channel_dps = staged_diag.map(|d| d.effective_channel_dps);
    let mut warnings = eval.warnings;
    if let Some(diag) = staged_diag {
        warnings.push(format!("STAGED_CHANNEL_DPS_INFLATED: {}", diag.warning_message()));
    }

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
