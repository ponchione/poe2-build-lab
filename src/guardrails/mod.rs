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
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, InputFormat, buildspec_to_xml};
use crate::config::WorkspacePaths;
use crate::db::{IndexDb, default_db_path};
use crate::eval::UpstreamPins;
use crate::export::{CANONICAL_MILESTONES, ExportIndex, derive_milestone_variant};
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

/// Loads a `BuildSpec` from a file path (`.toml`, `.json`, `.xml`), inline XML, or PoB2 share code
/// by delegating to the canonical loader [`crate::buildspec::load_buildspec_input`].
pub fn load_buildspec_input(
    input: &str,
    milestone: Option<&str>,
) -> Result<(String, InputFormat, BuildSpec)> {
    let loaded = crate::buildspec::load_buildspec_input(input, milestone, None)?;
    Ok((loaded.source, loaded.format, loaded.spec))
}

fn canonical_milestone_index(milestone: &str) -> Option<usize> {
    let target = milestone.trim();
    CANONICAL_MILESTONES
        .iter()
        .position(|&m| m.eq_ignore_ascii_case(target))
}

fn has_sibling_milestone_override(base_path: &Path, milestone: &str) -> bool {
    let Some(parent) = base_path.parent() else {
        return false;
    };
    let stem = base_path.file_stem().and_then(|s| s.to_str());
    let mut candidates = Vec::new();
    if let Some(s) = stem.filter(|s| !s.is_empty()) {
        candidates.push(parent.join(format!("{s}.{milestone}.toml")));
        candidates.push(parent.join(format!("{s}.{milestone}.json")));
    }
    if stem != Some("spec") {
        candidates.push(parent.join(format!("spec.{milestone}.toml")));
        candidates.push(parent.join(format!("spec.{milestone}.json")));
    }
    candidates.into_iter().any(|p| p.is_file())
}

fn is_gem_support_in_db(gem_id: &str, db: &IndexDb) -> Result<bool> {
    if db.get_entity("support", gem_id, "")?.is_some() {
        return Ok(true);
    }
    if let Some(row) = db.get_entity("gem", gem_id, "")? {
        return Ok(row
            .json
            .get("is_support")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false));
    }
    Ok(gem_id.to_ascii_lowercase().contains("supportgem"))
}

fn enforce_milestone_gem_and_support_caps(
    spec: &BuildSpec,
    milestone: &MilestoneProfile,
    db: &IndexDb,
    findings: &mut Vec<AuditFinding>,
) -> Result<()> {
    for (idx, group) in spec.skills.iter().enumerate() {
        if !group.enabled {
            continue;
        }
        let group_idx = idx + 1;
        let label = group
            .label
            .clone()
            .or_else(|| group.gems.first().map(|g| g.id.clone()))
            .unwrap_or_else(|| format!("Group {group_idx}"));

        let mut support_count = 0usize;
        for gem in &group.gems {
            if !gem.enabled {
                continue;
            }
            if is_gem_support_in_db(&gem.id, db)? {
                support_count += 1;
            }
            if gem.level > milestone.max_gem_level {
                findings.push(AuditFinding::error(
                    0,
                    "GEM_LEVEL_EXCEEDS_MILESTONE",
                    format!(
                        "skill group {group_idx} ('{label}') gem '{}' is level {}, exceeding milestone '{}' max_gem_level {}",
                        gem.id, gem.level, milestone.name, milestone.max_gem_level
                    ),
                ));
            }
        }
        if support_count as u32 > milestone.max_support_gems {
            findings.push(AuditFinding::error(
                0,
                "SUPPORT_COUNT_EXCEEDS_MILESTONE",
                format!(
                    "skill group {group_idx} ('{label}') links {support_count} enabled support gem(s), exceeding milestone '{}' max_support_gems {}",
                    milestone.name, milestone.max_support_gems
                ),
            ));
        }
    }
    Ok(())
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

    // Auto-derive a legal earlier-milestone prefix variant when `--milestone` requests an
    // earlier progression stage than `spec.meta.milestone` (`docs/AUDIT.md` H15, §6.3).
    let orig_milestone = {
        let m = spec.meta.milestone.trim();
        if m.is_empty() { "endgame" } else { m }
    };
    let working_spec = if opts.milestone.is_some()
        && let Some(orig_pos) = canonical_milestone_index(orig_milestone)
        && let Some(req_pos) = canonical_milestone_index(effective_milestone)
        && req_pos < orig_pos
    {
        let export_index = ExportIndex::load(db)?;
        let base_path = {
            let p = Path::new(&source);
            p.is_file().then_some(p)
        };
        let mut staged = derive_milestone_variant(
            spec,
            base_path,
            milestone_profile,
            guardrail_profile,
            starter_profiles,
            graph,
            &export_index,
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

    // -----------------------------------------------------------------------
    // Precondition: Tree legality (§6.4, M3.1) — runs BEFORE loading into PoB2
    // -----------------------------------------------------------------------
    let engine_grants =
        EngineTreeGrants::infer_from_tree_with_strict(graph, &working_spec, opts.strict_ws_pool);
    let tree_legality = validate_tree(graph, &working_spec, &milestone_ctx, &engine_grants);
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

    // Pre-load static PoB2 engine limit: >3 charms or Charm 4+ slots abort `sup.load_xml`
    // in PoB2 Lua (`CalcPerform.lua:1836`), so catch and return a structured unverified report
    // before invoking `load_xml` (`docs/AUDIT.md` H15).
    if let Some(msg) = pass1_coverage::check_charm_limit_violation(&working_spec) {
        let total_passives = working_spec.tree.nodes.len()
            + working_spec.tree.weapon_set_1.len()
            + working_spec.tree.weapon_set_2.len()
            + working_spec.tree.weapon_set_3.len();
        let total_items = working_spec
            .items
            .iter()
            .filter(|it| {
                it.slot.as_deref().is_some_and(|s| !s.is_empty())
                    || working_spec.tree.jewels.values().any(|k| k == &it.key)
            })
            .count();
        let total_gems = working_spec
            .skills
            .iter()
            .filter(|g| g.enabled)
            .flat_map(|g| g.gems.iter())
            .filter(|g| g.enabled)
            .count();
        let charm_finding = AuditFinding::error(1, "ENGINE_LIMIT_CHARMS_OVER_3", msg.clone());
        let pass1 = Pass1CoverageReport {
            passed: false,
            engine_unverified: true,
            total_passives,
            total_items,
            total_gems,
            passive_issues: Vec::new(),
            item_issues: Vec::new(),
            gem_issues: Vec::new(),
            core_mechanics: Vec::new(),
            engine_limits_hit: vec![msg],
            findings: vec![charm_finding.clone()],
        };
        all_findings.push(charm_finding);
        return Ok(AuditReport {
            passed: false,
            engine_unverified: true,
            input: source,
            input_format,
            profile: effective_profile_name.to_string(),
            milestone: effective_milestone.to_string(),
            upstream,
            worker: worker_hello,
            tree_legality,
            headline_metrics: None,
            burst_metrics: None,
            pass1_coverage: Some(pass1),
            pass2_config: None,
            pass3_starter_gear: None,
            pass4_survivability: None,
            pass5_resources: None,
            pass6_playability: None,
            findings: all_findings,
        });
    }

    // Milestone level, max_gem_level, and max_support_gems enforcement (H15, M10).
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

    // -----------------------------------------------------------------------
    // Initial load (full spec as submitted) -> verify APPLIED_STATE_MISMATCH + Pass 1 + Pass 2
    // -----------------------------------------------------------------------
    let full_xml = buildspec_to_xml(&working_spec, &milestone_ctx)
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
    let pass1 = run_pass1_coverage(&working_spec, &full_load.applied_state.coverage, graph, db)?;
    let engine_unverified = pass1.engine_unverified;
    all_findings.extend(pass1.findings.clone());

    // Pass 2 — Honest configuration
    let mut pass2_analysis = run_pass2_config(
        &working_spec,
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
        let primary_ws = working_spec.character.weapon_set.clamp(1, 3);
        let primary_group = primary_skill_group_for_ws(&working_spec, primary_ws);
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
        (working_spec, None)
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

    if keys.optional_f64(primary_eval, "TotalDPS")?.is_none()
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

    // Evaluate any non-persistent maintenance groups on their bound weapon set (`group.sets[0]`)
    // to inspect their PoB2 `Duration` for Pass 6 (M12).
    let maint_groups = non_persistent_maintenance_group_indices(&headline_spec, db)?;
    let mut maint_evals: BTreeMap<usize, EvalOutput> = BTreeMap::new();
    for g_idx in maint_groups {
        let group_ws = headline_spec
            .skills
            .get(g_idx.saturating_sub(1))
            .and_then(|g| g.sets.first().copied())
            .map(|ws| ws.clamp(1, 3))
            .unwrap_or(primary_ws);
        let eval_out = sup
            .eval(Some(group_ws), Some(g_idx))
            .with_context(|| format!("PoB2 eval failed for maintenance group {g_idx}"))?;
        maint_evals.insert(g_idx, eval_out);
    }

    // Pass 4 — Survivability floors (on headline primary weapon set)
    let floors = guardrail_profile.survivability_for_milestone(effective_milestone)?;
    let pass4 =
        run_pass4_survivability(&headline_spec, floors, keys, primary_eval, graph, db)?;

    // Pass 5 — Dual / multi-weapon-set resources (across all used weapon sets)
    let pass5 = run_pass5_resources_with_db(
        &headline_spec,
        guardrail_profile,
        keys,
        &ws_evals,
        Some(db),
    )?;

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
    let mut loaded = crate::buildspec::load_buildspec_input(
        input,
        opts.milestone.as_deref(),
        Some(paths),
    )?;
    let graph = PassiveGraph::load_from_workspace(paths)?;
    let db = IndexDb::open_readonly(&default_db_path(paths)).with_context(|| {
        "failed to open data/poe2.db (run `poe2lab ingest` first to build the mechanics index)"
    })?;
    let keys = OutputKeyRegistry::load_from_workspace(paths)?;
    let milestones = MilestonesFile::load_from_workspace(paths)?;
    let guardrails = GuardrailsFile::load_from_workspace(paths)?;
    let starter_profiles = StarterGearProfileFile::load_from_workspace(paths)?;

    // Preserve the spec's original milestone when `opts.milestone` was specified without a sibling
    // `<stem>.<m>.toml`/`.json` override so `audit_spec_with_supervisor` knows whether to
    // auto-derive an earlier-milestone prefix variant (`docs/AUDIT.md` H15).
    if let Some(req_milestone) = opts.milestone.as_deref() {
        match loaded.format {
            InputFormat::BuildSpecToml | InputFormat::BuildSpecJson => {
                let src_path = Path::new(&loaded.source);
                if src_path.is_file() && !has_sibling_milestone_override(src_path, req_milestone) {
                    let base_spec = BuildSpec::from_file(src_path)?;
                    loaded.spec.meta.milestone = base_spec.meta.milestone;
                }
            }
            InputFormat::Pob2Xml | InputFormat::ShareCode => {
                if let (Some(req_pos), Some(end_pos)) = (
                    canonical_milestone_index(req_milestone),
                    canonical_milestone_index("endgame"),
                ) && req_pos < end_pos
                    && let Ok(target_profile) = milestones.get(req_milestone)
                    && loaded.spec.character.level > target_profile.level
                {
                    loaded.spec.meta.milestone = "endgame".to_string();
                }
            }
        }
    }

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
        loaded.source,
        loaded.format,
        &loaded.spec,
        opts,
    );
    let _ = sup.shutdown();
    res
}
