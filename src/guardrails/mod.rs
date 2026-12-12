pub mod output_keys;
pub mod pass1_coverage;
pub mod pass2_config;
pub mod pass3_starter_gear;
pub mod pass4_survivability;
pub mod pass5_resources;
pub mod pass6_playability;
pub mod profiles;
pub mod types;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, buildspec_to_xml, decode_share_code, xml_to_buildspec};
use crate::config::WorkspacePaths;
use crate::db::{IndexDb, default_db_path};
use crate::eval::{InputFormat, UpstreamPins};
use crate::pob::{EvalOutput, HelloFrame, PobSupervisor};
use crate::tree::{EngineTreeGrants, PassiveGraph, TreeValidationReport, validate_tree};

pub use output_keys::{OutputKeyError, OutputKeyRegistry, output_keys_fixture_path};
pub use pass1_coverage::{CoreMechanicCheck, Pass1CoverageReport, run_pass1_coverage};
pub use pass2_config::{
    ClaimEvaluation, ConditionalEntityReview, Pass2Analysis, Pass2ConfigReport, run_pass2_config,
};
pub use pass3_starter_gear::{
    GeneratedStarterBuild, GeneratedStarterItem, Pass3StarterGearReport, generate_starter_build,
    roll_mod_line, run_pass3_starter_gear,
};
pub use pass4_survivability::{
    AilmentAnswerCheck, MaxHitCheck, Pass4SurvivabilityReport, RecoverySummary, ResistCheck,
    run_pass4_survivability,
};
pub use pass5_resources::{
    Pass5ResourcesReport, WeaponSetResourceReport, active_weapon_sets_for_spec,
    primary_skill_group_for_ws, run_pass5_resources,
};
pub use pass6_playability::{
    Pass6PlayabilityReport, SkillPlayabilityEntry, non_persistent_maintenance_group_indices,
    run_pass6_playability,
};
pub use profiles::{
    BenchmarkJewelTemplate, ConfigGuardrailSettings, GuardrailProfile, GuardrailsFile,
    MilestoneProfile, MilestonesFile, PlayabilityGuardrailSettings, ResourceGuardrailSettings,
    StarterGearGuardrailSettings, StarterGearMilestoneTemplate, StarterGearProfileFile,
    SurvivabilityFloors, guardrails_profile_path, milestones_profile_path,
    starter_gear_profile_path,
};
pub use types::{AuditFinding, EvalMetricsSummary, FindingSeverity};

#[derive(Debug, Clone)]
pub struct AuditOptions {
    /// Override guardrail profile (`balanced`, `relaxed`, `active`).
    /// Defaults to `spec.meta.profile` (or `"balanced"` if empty).
    pub profile: Option<String>,
    /// Override milestone (`act1`, `act3`, `act6`, `early-maps`, `endgame`).
    /// Defaults to `spec.meta.milestone` (or `"endgame"` if empty).
    pub milestone: Option<String>,
    /// Enforce §6.4 Rule 3 `strict_ws_pool` check (default `true`).
    pub strict_ws_pool: bool,
    /// Skip Pass 3 starter-gear re-evaluation (default `false`; always `false` in CLI).
    pub skip_starter_gear: bool,
}

impl Default for AuditOptions {
    fn default() -> Self {
        Self {
            profile: None,
            milestone: None,
            strict_ws_pool: true,
            skip_starter_gear: false,
        }
    }
}

/// Complete structured report emitted by `poe2lab audit` (§6.6).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditReport {
    pub passed: bool,
    pub engine_unverified: bool,
    pub input: String,
    pub input_format: InputFormat,
    pub profile: String,
    pub milestone: String,
    pub upstream: UpstreamPins,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<HelloFrame>,
    pub tree_legality: TreeValidationReport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headline_metrics: Option<EvalMetricsSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub burst_metrics: Option<EvalMetricsSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pass1_coverage: Option<Pass1CoverageReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pass2_config: Option<Pass2ConfigReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pass3_starter_gear: Option<Pass3StarterGearReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pass4_survivability: Option<Pass4SurvivabilityReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pass5_resources: Option<Pass5ResourcesReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pass6_playability: Option<Pass6PlayabilityReport>,
    #[serde(default)]
    pub findings: Vec<AuditFinding>,
}

impl AuditReport {
    pub fn has_finding_code(&self, code: &str) -> bool {
        self.findings.iter().any(|f| f.code == code)
    }

    pub fn error_codes(&self) -> Vec<&str> {
        self.findings
            .iter()
            .filter(|f| f.severity == FindingSeverity::Error)
            .map(|f| f.code.as_str())
            .collect()
    }
}

/// Loads a `BuildSpec` from a file path (`.toml`, `.json`, `.xml`), inline XML, or PoB2 share code.
pub fn load_buildspec_input(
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
                    let mut spec = xml_to_buildspec(&decoded_xml).with_context(|| {
                        format!("failed to parse decoded share code from {source}")
                    })?;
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

/// Runs the full §6.6 guardrail audit (tree legality precondition + all 6 passes) on a `BuildSpec`
/// using an already-running [`PobSupervisor`].
#[allow(clippy::too_many_arguments)]
pub fn audit_spec_with_supervisor(
    paths: &WorkspacePaths,
    sup: &mut PobSupervisor,
    graph: &PassiveGraph,
    db: &IndexDb,
    keys: &OutputKeyRegistry,
    milestones: &MilestonesFile,
    guardrails: &GuardrailsFile,
    starter_profiles: &StarterGearProfileFile,
    source: String,
    input_format: InputFormat,
    spec: &BuildSpec,
    opts: &AuditOptions,
) -> Result<AuditReport> {
    let lock = paths.load_vendor_lock()?;
    let upstream = UpstreamPins::from_lock(&lock);

    // Cross-verify profiles/milestones.toml against data/poe2.db ground truth.
    milestones.verify_against_db(db)?;

    let effective_milestone = opts
        .milestone
        .as_deref()
        .or_else(|| {
            let m = spec.meta.milestone.trim();
            if m.is_empty() { None } else { Some(m) }
        })
        .unwrap_or(&milestones.default_milestone);
    let milestone_profile = milestones.get(effective_milestone)?;
    let milestone_ctx = milestone_profile.to_milestone_context();

    let effective_profile_name = opts
        .profile
        .as_deref()
        .or_else(|| {
            let p = spec.meta.profile.trim();
            if p.is_empty() { None } else { Some(p) }
        })
        .unwrap_or(&guardrails.default_profile);
    let guardrail_profile = guardrails.get(effective_profile_name)?;

    let worker_hello = sup.boot_info().map(|b| b.hello.clone());
    let mut all_findings: Vec<AuditFinding> = Vec::new();

    // -----------------------------------------------------------------------
    // Precondition: Tree legality (§6.4, M3.1) — runs BEFORE loading into PoB2
    // -----------------------------------------------------------------------
    let engine_grants =
        EngineTreeGrants::infer_from_tree_with_strict(graph, spec, opts.strict_ws_pool);
    let tree_legality = validate_tree(graph, spec, &milestone_ctx, &engine_grants);
    if !tree_legality.legal {
        for v in &tree_legality.violations {
            all_findings.push(AuditFinding::error(
                0,
                v.code.as_str(),
                format!("[Tree Rule {}] {}", v.rule, v.message),
            ));
        }
        return Ok(AuditReport {
            passed: false,
            engine_unverified: false,
            input: source,
            input_format,
            profile: effective_profile_name.to_string(),
            milestone: effective_milestone.to_string(),
            upstream,
            worker: worker_hello,
            tree_legality,
            headline_metrics: None,
            burst_metrics: None,
            pass1_coverage: None,
            pass2_config: None,
            pass3_starter_gear: None,
            pass4_survivability: None,
            pass5_resources: None,
            pass6_playability: None,
            findings: all_findings,
        });
    }

    // -----------------------------------------------------------------------
    // Initial load (full spec as submitted) -> verify APPLIED_STATE_MISMATCH + Pass 1 + Pass 2
    // -----------------------------------------------------------------------
    let full_xml = buildspec_to_xml(spec, &milestone_ctx)
        .context("failed to render BuildSpec XML for audit")?;
    let full_load = sup
        .load_xml(&full_xml)
        .context("PoB2 worker load failed during audit (check APPLIED_STATE_MISMATCH)")?;

    // §6.4 cross-check: applied-state must show no dropped nodes (enforced by load_xml) and no
    // passive point warnings.
    for warn in &full_load.applied_state.warnings {
        let lower = warn.to_ascii_lowercase();
        if lower.contains("passive") && (lower.contains("exceed") || lower.contains("too many") || lower.contains("point")) {
            all_findings.push(AuditFinding::error(
                0,
                "POB_PASSIVE_POINT_WARNING",
                format!("PoB2 reported passive point warning despite tree validation: {warn}"),
            ));
        }
    }

    // Pass 1 — Model coverage
    let pass1 = run_pass1_coverage(spec, &full_load.applied_state.coverage, graph, db)?;
    let engine_unverified = pass1.engine_unverified;
    all_findings.extend(pass1.findings.clone());

    // Pass 2 — Honest configuration
    let mut pass2_analysis = run_pass2_config(
        spec,
        milestone_profile,
        guardrail_profile,
        &full_load.applied_state,
        graph,
        db,
    )?;

    // If Pass 2 separated burst-only claims (< headline_min_uptime), capture burst metrics from the
    // full-claims load, then reload the clean headline spec (burst-only claims switched off) so
    // headline metrics, Pass 4, and Pass 5 reflect ONLY honest headline uptime!
    let (headline_spec, burst_metrics) = if let Some(headline_override) =
        pass2_analysis.headline_spec_override.take()
    {
        let primary_ws = spec.character.weapon_set.clamp(1, 3);
        let primary_group = primary_skill_group_for_ws(spec, primary_ws);
        let burst_eval = sup
            .eval(Some(primary_ws), Some(primary_group))
            .context("failed to evaluate burst metrics in PoB2")?;
        let burst_summary = EvalMetricsSummary::extract(keys, &burst_eval)
            .map_err(|e| anyhow::anyhow!("burst output key check failed: {e}"))?;
        pass2_analysis.report.burst_metrics = Some(burst_summary.clone());

        let headline_xml = buildspec_to_xml(&headline_override, &milestone_ctx)
            .context("failed to render headline-only BuildSpec XML")?;
        sup.load_xml(&headline_xml)
            .context("failed to load headline-only BuildSpec into PoB2")?;
        (headline_override, Some(burst_summary))
    } else {
        (spec.clone(), None)
    };

    all_findings.extend(pass2_analysis.report.findings.clone());

    // -----------------------------------------------------------------------
    // Evaluate headline state across all active weapon sets + maintenance groups
    // -----------------------------------------------------------------------
    let used_ws = active_weapon_sets_for_spec(&headline_spec);
    let mut ws_evals: BTreeMap<u8, EvalOutput> = BTreeMap::new();
    for &ws in &used_ws {
        let group_idx = primary_skill_group_for_ws(&headline_spec, ws);
        let eval_out = sup
            .eval(Some(ws), Some(group_idx))
            .with_context(|| format!("PoB2 eval failed on weapon set {ws}"))?;
        ws_evals.insert(ws, eval_out);
    }

    let primary_ws = if ws_evals.contains_key(&headline_spec.character.weapon_set) {
        headline_spec.character.weapon_set
    } else {
        used_ws[0]
    };
    let primary_eval = ws_evals
        .get(&primary_ws)
        .expect("primary weapon set evaluated");

    let headline_metrics = EvalMetricsSummary::extract(keys, primary_eval)
        .map_err(|e| anyhow::anyhow!("headline output key check failed: {e}"))?;

    // Evaluate any non-persistent maintenance groups to inspect their PoB2 `Duration` for Pass 6.
    let maint_groups = non_persistent_maintenance_group_indices(&headline_spec, db)?;
    let mut maint_evals: BTreeMap<usize, EvalOutput> = BTreeMap::new();
    for g_idx in maint_groups {
        let eval_out = sup
            .eval(Some(primary_ws), Some(g_idx))
            .with_context(|| format!("PoB2 eval failed for maintenance group {g_idx}"))?;
        maint_evals.insert(g_idx, eval_out);
    }

    // Pass 4 — Survivability floors (on headline primary weapon set)
    let floors = guardrail_profile.survivability_for_milestone(effective_milestone)?;
    let pass4 =
        run_pass4_survivability(&headline_spec, floors, keys, primary_eval, graph, db)?;

    // Pass 5 — Dual / multi-weapon-set resources (across all used weapon sets)
    let pass5 = run_pass5_resources(&headline_spec, guardrail_profile, keys, &ws_evals)?;

    // Pass 6 — Playability
    let pass6 = run_pass6_playability(&headline_spec, guardrail_profile, keys, &maint_evals, db)?;

    // Pass 3 — Starter-gear gate (runs after target evals so worker switches once to starter gear)
    let pass3 = if opts.skip_starter_gear {
        None
    } else {
        let p3 = run_pass3_starter_gear(
            &headline_spec,
            milestone_profile,
            guardrail_profile,
            starter_profiles,
            keys,
            graph,
            db,
            sup,
        )?;
        Some(p3)
    };

    if let Some(p3) = &pass3 {
        all_findings.extend(p3.findings.clone());
    }
    all_findings.extend(pass4.findings.clone());
    all_findings.extend(pass5.findings.clone());
    all_findings.extend(pass6.findings.clone());

    let pass3_ok = pass3.as_ref().is_none_or(|p| p.passed);
    let passed = tree_legality.legal
        && !engine_unverified
        && pass1.passed
        && pass2_analysis.report.passed
        && pass3_ok
        && pass4.passed
        && pass5.passed
        && pass6.passed
        && all_findings
            .iter()
            .all(|f| f.severity != FindingSeverity::Error);

    Ok(AuditReport {
        passed,
        engine_unverified,
        input: source,
        input_format,
        profile: effective_profile_name.to_string(),
        milestone: effective_milestone.to_string(),
        upstream,
        worker: worker_hello,
        tree_legality,
        headline_metrics: Some(headline_metrics),
        burst_metrics,
        pass1_coverage: Some(pass1),
        pass2_config: Some(pass2_analysis.report),
        pass3_starter_gear: pass3,
        pass4_survivability: Some(pass4),
        pass5_resources: Some(pass5),
        pass6_playability: Some(pass6),
        findings: all_findings,
    })
}

/// Top-level convenience entry point: spawns a [`PobSupervisor`], loads workspace profiles / DB /
/// passive graph / verified `output_keys.json`, audits `input`, and shuts the worker down cleanly.
pub fn run_audit(
    paths: &WorkspacePaths,
    input: &str,
    opts: &AuditOptions,
    boot_timeout: Duration,
    request_timeout: Duration,
) -> Result<AuditReport> {
    let (source, input_format, spec) = load_buildspec_input(input, opts.milestone.as_deref())?;
    let graph = PassiveGraph::load_from_workspace(paths)?;
    let db = IndexDb::open_readonly(&default_db_path(paths)).with_context(|| {
        "failed to open data/poe2.db (run `poe2lab ingest` first to build the mechanics index)"
    })?;
    let keys = OutputKeyRegistry::load_from_workspace(paths)?;
    let milestones = MilestonesFile::load_from_workspace(paths)?;
    let guardrails = GuardrailsFile::load_from_workspace(paths)?;
    let starter_profiles = StarterGearProfileFile::load_from_workspace(paths)?;

    let mut sup = PobSupervisor::new(paths.clone(), boot_timeout, request_timeout)?;
    let res = audit_spec_with_supervisor(
        paths,
        &mut sup,
        &graph,
        &db,
        &keys,
        &milestones,
        &guardrails,
        &starter_profiles,
        source,
        input_format,
        &spec,
        opts,
    );
    let _ = sup.shutdown();
    res
}
