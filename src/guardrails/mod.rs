mod ailment_match;
mod milestone_prefix;
pub mod milestone_staging;
mod milestone_tree;
pub mod output_keys;
pub mod pass1_coverage;
pub mod pass2_config;
pub mod pass3_starter_gear;
pub mod pass4_survivability;
pub mod pass5_resources;
pub mod pass6_playability;
mod playability_caps;
pub mod profiles;
mod runner;
mod starter_catalog;
pub mod types;

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, InputFormat, buildspec_to_xml};
use crate::config::{UpstreamPins, WorkspacePaths};
use crate::db::{ExportIndex, IndexDb};
use crate::pob::{AppliedStateReport, EvalOutput, EvalRequestOptions, HelloFrame, PobSupervisor};
use crate::tree::{PassiveGraph, TreeValidationReport, validate_tree_inferred};

pub use milestone_staging::{
    CANONICAL_MILESTONES, MilestoneVariantSource, StagedMilestoneSpec, canonical_milestone_index,
    canonical_milestone_rank, derive_milestone_tree_only, derive_milestone_variant,
    derive_milestone_variant_opt_index,
};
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
    primary_skill_group_for_ws, run_pass5_resources, run_pass5_resources_with_db,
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
pub use runner::run_audit;
pub use types::{AuditFinding, EvalMetricsSummary, FindingSeverity};

use pass3_starter_gear::run_pass3_starter_gear_with_spec;
use pass6_playability::run_pass6_playability_with_durations;
use playability_caps::{
    inspect_all_group_capabilities, non_persistent_maintenance_group_indices_from_caps,
};
use runner::{
    build_charm_limit_audit, build_illegal_tree_audit, collect_maintenance_durations,
    enforce_milestone_gem_and_support_caps,
};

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

/// Optional pre-loaded context passed to [`audit_spec_with_eval_and_context`] to avoid redundant
/// disk/DB work across repeated audits (e.g. UI overview and optimizer finalization).
#[derive(Debug, Clone, Copy, Default)]
pub struct AuditContext<'a> {
    pub upstream: Option<&'a UpstreamPins>,
    pub export_index: Option<&'a ExportIndex>,
    pub skip_milestone_db_verify: bool,
}

/// Full [`AuditReport`] paired with the primary headline [`EvalOutput`], [`AppliedStateReport`],
/// headline `BuildSpec`, and Pass 3 starter `BuildSpec` captured before worker teardown/switch.
#[derive(Debug, Clone)]
pub struct AuditWithEval {
    pub report: AuditReport,
    pub primary_eval: Option<EvalOutput>,
    pub applied_state: Option<AppliedStateReport>,
    pub headline_spec: Option<BuildSpec>,
    pub starter_spec: Option<BuildSpec>,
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

/// Loads a `BuildSpec` from a file path (`.toml`, `.json`, `.xml`), inline XML, or PoB2 share code
/// by delegating to the canonical loader [`crate::buildspec::load_buildspec_input`].
pub fn load_buildspec_input(
    input: &str,
    milestone: Option<&str>,
) -> Result<(String, InputFormat, BuildSpec)> {
    let loaded = crate::buildspec::load_buildspec_input(input, milestone, None)?;
    Ok((loaded.source, loaded.format, loaded.spec))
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
    audit_spec_with_eval_and_context(
        paths,
        sup,
        graph,
        db,
        keys,
        milestones,
        guardrails,
        starter_profiles,
        source,
        input_format,
        spec,
        opts,
        AuditContext::default(),
    )
    .map(|out| out.report)
}

/// Runs the full §6.6 guardrail audit on a `BuildSpec` using an already-running [`PobSupervisor`],
/// returning both the [`AuditReport`] and captured primary headline evaluation / applied state /
/// Pass 3 starter spec before worker state changes.
#[allow(clippy::too_many_arguments)]
pub fn audit_spec_with_eval_and_context(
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
    ctx: AuditContext<'_>,
) -> Result<AuditWithEval> {
    let upstream = match ctx.upstream {
        Some(u) => u.clone(),
        None => UpstreamPins::from_lock(&paths.load_vendor_lock()?),
    };

    if !ctx.skip_milestone_db_verify {
        milestones.verify_against_db(db)?;
    }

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

    let orig_milestone = {
        let m = spec.meta.milestone.trim();
        if m.is_empty() { "endgame" } else { m }
    };
    let working_spec = if opts.milestone.is_some()
        && let Some(orig_pos) = canonical_milestone_index(orig_milestone)
        && let Some(req_pos) = canonical_milestone_index(effective_milestone)
        && req_pos < orig_pos
    {
        let base_path = {
            let p = Path::new(&source);
            p.is_file().then_some(p)
        };
        let mut staged = derive_milestone_variant_opt_index(
            spec,
            base_path,
            milestone_profile,
            guardrail_profile,
            starter_profiles,
            graph,
            ctx.export_index,
            db,
            opts.strict_ws_pool,
            req_pos,
        )?;
        milestone_ctx.strip_milestone_owned_config(&mut staged.spec.config);
        staged.spec
    } else {
        let mut cloned = spec.clone();
        cloned.meta.milestone = effective_milestone.to_string();
        if opts.milestone.is_some() {
            milestone_ctx.strip_milestone_owned_config(&mut cloned.config);
        }
        cloned
    };

    let (_, tree_legality) =
        validate_tree_inferred(graph, &working_spec, &milestone_ctx, opts.strict_ws_pool);
    if !tree_legality.legal {
        return Ok(build_illegal_tree_audit(
            source,
            input_format,
            effective_profile_name.to_string(),
            effective_milestone.to_string(),
            upstream,
            worker_hello,
            tree_legality,
            all_findings,
        ));
    }

    if let Some(msg) = pass1_coverage::check_charm_limit_violation(&working_spec) {
        return Ok(build_charm_limit_audit(
            &working_spec,
            msg,
            source,
            input_format,
            effective_profile_name.to_string(),
            effective_milestone.to_string(),
            upstream,
            worker_hello,
            tree_legality,
            all_findings,
        ));
    }

    if effective_milestone != "endgame" && working_spec.character.level > milestone_profile.level {
        all_findings.push(AuditFinding::error(
            0,
            "MILESTONE_LEVEL_EXCEEDED",
            format!(
                "character level {} exceeds milestone '{}' maximum level {}",
                working_spec.character.level, effective_milestone, milestone_profile.level
            ),
        ));
    }
    enforce_milestone_gem_and_support_caps(
        &working_spec,
        milestone_profile,
        db,
        &mut all_findings,
    )?;

    let full_xml = buildspec_to_xml(&working_spec, &milestone_ctx)
        .context("failed to render BuildSpec XML for audit")?;
    let full_load = sup
        .ensure_loaded_xml(&full_xml)
        .context("PoB2 worker load failed during audit (check APPLIED_STATE_MISMATCH)")?;

    for warn in &full_load.applied_state.warnings {
        let lower = warn.to_ascii_lowercase();
        if lower.contains("passive")
            && (lower.contains("exceed") || lower.contains("too many") || lower.contains("point"))
        {
            all_findings.push(AuditFinding::error(
                0,
                "POB_PASSIVE_POINT_WARNING",
                format!("PoB2 reported passive point warning despite tree validation: {warn}"),
            ));
        }
    }

    let pass1 = run_pass1_coverage(&working_spec, &full_load.applied_state.coverage, graph, db)?;
    let engine_unverified = pass1.engine_unverified;
    all_findings.extend(pass1.findings.clone());

    let mut pass2_analysis = run_pass2_config(
        &working_spec,
        milestone_profile,
        guardrail_profile,
        &full_load.applied_state,
        graph,
        db,
    )?;

    let no_cov_eval_opts = EvalRequestOptions {
        include_coverage: Some(false),
        ..Default::default()
    };

    let (headline_spec, burst_metrics, applied_state) =
        if let Some(headline_override) = pass2_analysis.headline_spec_override.take() {
            let primary_ws = working_spec.character.weapon_set.clamp(1, 3);
            let primary_group = primary_skill_group_for_ws(&working_spec, primary_ws);
            let burst_eval = sup
                .eval_with_options(Some(primary_ws), Some(primary_group), &no_cov_eval_opts)
                .context("failed to evaluate burst metrics in PoB2")?;
            let burst_summary = EvalMetricsSummary::extract(keys, &burst_eval)
                .map_err(|e| anyhow::anyhow!("burst output key check failed: {e}"))?;
            pass2_analysis.report.burst_metrics = Some(burst_summary.clone());

            let headline_xml = buildspec_to_xml(&headline_override, &milestone_ctx)
                .context("failed to render headline-only BuildSpec XML")?;
            let headline_load = sup
                .ensure_loaded_xml(&headline_xml)
                .context("failed to load headline-only BuildSpec into PoB2")?;
            (
                headline_override,
                Some(burst_summary),
                headline_load.applied_state,
            )
        } else {
            (working_spec, None, full_load.applied_state)
        };

    all_findings.extend(pass2_analysis.report.findings.clone());

    let used_ws = active_weapon_sets_for_spec(&headline_spec);
    let mut ws_evals: BTreeMap<u8, EvalOutput> = BTreeMap::new();
    for &ws in &used_ws {
        let group_idx = primary_skill_group_for_ws(&headline_spec, ws);
        let eval_out = sup
            .eval_with_options(Some(ws), Some(group_idx), &no_cov_eval_opts)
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
        .expect("primary weapon set evaluated")
        .clone();

    let headline_metrics = EvalMetricsSummary::extract(keys, &primary_eval)
        .map_err(|e| anyhow::anyhow!("headline output key check failed: {e}"))?;

    if keys.optional_f64(&primary_eval, "TotalDPS")?.is_none()
        && headline_metrics.combined_dps.abs() <= 1e-9
    {
        all_findings.push(AuditFinding::error(
            0,
            "PRIMARY_SKILL_DISABLED_OR_ZERO_DPS",
            format!(
                "primary skill group {} on Weapon Set {primary_ws} omitted `TotalDPS` and yielded CombinedDPS={:.2} (skill may be disabled or invalid for active weapon)",
                primary_eval.main_socket_group, headline_metrics.combined_dps
            ),
        ));
    }

    let group_caps = inspect_all_group_capabilities(&headline_spec, db)?;
    let maint_groups =
        non_persistent_maintenance_group_indices_from_caps(&headline_spec, &group_caps);
    let maint_durations = collect_maintenance_durations(
        &headline_spec,
        &maint_groups,
        primary_ws,
        &ws_evals,
        keys,
        sup,
    )?;

    let floors = guardrail_profile.survivability_for_milestone(effective_milestone)?;
    let pass4 = run_pass4_survivability(&headline_spec, floors, keys, &primary_eval, graph, db)?;
    let pass5 =
        run_pass5_resources_with_db(&headline_spec, guardrail_profile, keys, &ws_evals, Some(db))?;
    let pass6 = run_pass6_playability_with_durations(
        &headline_spec,
        guardrail_profile,
        &maint_durations,
        Some(&group_caps),
        db,
    )?;

    let (pass3, starter_spec) = if opts.skip_starter_gear {
        (None, None)
    } else {
        let (p3, s_spec) = run_pass3_starter_gear_with_spec(
            &headline_spec,
            milestone_profile,
            guardrail_profile,
            starter_profiles,
            keys,
            graph,
            db,
            sup,
        )?;
        (Some(p3), Some(s_spec))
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

    Ok(AuditWithEval {
        report: AuditReport {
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
        },
        primary_eval: Some(primary_eval),
        applied_state: Some(applied_state),
        headline_spec: Some(headline_spec),
        starter_spec,
    })
}
