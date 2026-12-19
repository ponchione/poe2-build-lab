use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};
use tracing::warn;

use crate::buildspec::{BuildSpec, MilestoneContext, buildspec_to_xml, load_buildspec_input};
use crate::config::WorkspacePaths;
use crate::db::{IndexDb, default_db_path};
use crate::guardrails::{
    AuditReport, GuardrailsFile, OutputKeyRegistry, Pass4SurvivabilityReport, SurvivabilityFloors,
    active_weapon_sets_for_spec, primary_skill_group_for_ws, run_pass4_survivability,
};
use crate::pob::{EvalRequestOptions, PobSupervisor};
use crate::tree::PassiveGraph;

use super::death_log::{DeathLogOptions, validate_slug};

pub(crate) const PASS4_OUTPUT_KEYS: &[&str] = &[
    "PhysicalMaximumHitTaken",
    "FireMaximumHitTaken",
    "ColdMaximumHitTaken",
    "LightningMaximumHitTaken",
    "ChaosMaximumHitTaken",
    "PhysicalEnemyDamage",
    "FireEnemyDamage",
    "ColdEnemyDamage",
    "LightningEnemyDamage",
    "ChaosEnemyDamage",
    "FireResist",
    "ColdResist",
    "LightningResist",
    "ChaosResist",
    "FireResistOverCap",
    "ColdResistOverCap",
    "LightningResistOverCap",
    "ChaosResistOverCap",
    "MissingFireResist",
    "MissingColdResist",
    "MissingLightningResist",
    "MissingChaosResist",
    "TotalEHP",
    "Life",
    "EnergyShield",
    "Armour",
    "Evasion",
    "Ward",
    "WardRegenRecovery",
    "Mana",
    "ManaRegenRecovery",
    "ManaLeechRateTotal",
    "ManaOnHitRate",
    "LifeRegenRecovery",
    "EnergyShieldRegenRecovery",
    "EnergyShieldRecharge",
    "LifeRecharge",
    "LifeLeechRateTotal",
    "EnergyShieldLeechRateTotal",
    "LifeRecoupRecoveryAvg",
    "EnergyShieldRecoupRecoveryAvg",
    "LifeOnHitRate",
    "EnergyShieldOnHitRate",
    "LifeFlaskRecovery",
    "StunAvoidChance",
    "StunThreshold",
    "AilmentThreshold",
    "FreezeAvoidChance",
    "BleedAvoidChance",
    "PoisonAvoidChance",
    "ShockAvoidChance",
    "IgniteAvoidChance",
    "ChillAvoidChance",
    "CurseAvoidChance",
    "ChannelTime",
    "Speed",
    "AverageDamage",
    "TotalDPS",
    "FullDPS",
];

const PASS4_EVAL_OPTS: EvalRequestOptions<'static> = EvalRequestOptions {
    include_coverage: Some(false),
    include_warnings: Some(false),
    output_keys: Some(PASS4_OUTPUT_KEYS),
    include_skill_dps: Some(false),
    include_minion_outputs: Some(false),
};

/// Optional pre-loaded workspace resources passed into death-log helpers so callers like MCP or
/// CLI can reuse already-loaded graphs, databases, and profile files.
#[derive(Default)]
pub struct DeathLogResources<'a> {
    pub graph: Option<&'a PassiveGraph>,
    pub db: Option<&'a IndexDb>,
    pub keys: Option<&'a OutputKeyRegistry>,
    pub guardrails: Option<&'a GuardrailsFile>,
}

/// Pre-parsed inputs and resolved audit/profile state shared between [`prepare_death_log`] and
/// [`super::death_log::finish_death_log`] so callers never double-load `BuildSpec` or
/// `latest_audit.json`.
#[derive(Debug, Clone)]
pub struct PreparedDeathLog {
    pub build_source: String,
    pub spec: BuildSpec,
    pub slug: String,
    pub effective_milestone: String,
    pub milestone_context: MilestoneContext,
    pub effective_profile: String,
    pub floors: SurvivabilityFloors,
    pub cached_pass4: Option<(Pass4SurvivabilityReport, String)>,
    pub needs_live_worker: bool,
}

impl PreparedDeathLog {
    pub fn needs_live_worker(&self) -> bool {
        self.needs_live_worker
    }
}

/// Load `BuildSpec`, resolve slug/profile/milestone floors, and inspect cached audit snapshots
/// once, indicating whether a live [`PobSupervisor`] Pass 4 evaluation is required.
pub fn prepare_death_log(
    paths: &WorkspacePaths,
    opts: &DeathLogOptions,
) -> Result<PreparedDeathLog> {
    prepare_death_log_with_resources(paths, opts, &DeathLogResources::default())
}

/// Variant of [`prepare_death_log`] reusing caller-provided workspace resources.
pub fn prepare_death_log_with_resources(
    paths: &WorkspacePaths,
    opts: &DeathLogOptions,
    resources: &DeathLogResources<'_>,
) -> Result<PreparedDeathLog> {
    if opts.source.trim().is_empty() {
        bail!("--source must not be empty");
    }

    let loaded = load_buildspec_input(&opts.build_input, opts.milestone.as_deref(), Some(paths))?;
    let build_source = loaded.source;
    let spec = loaded.spec;
    let slug = resolve_death_slug(opts, &spec)?;
    let effective_milestone = loaded.milestone;
    let milestone_context = loaded.milestone_context;

    let owned_guardrails;
    let guardrails = match resources.guardrails {
        Some(g) => g,
        None => {
            owned_guardrails = GuardrailsFile::load_from_workspace(paths)?;
            &owned_guardrails
        }
    };

    let cached_audit = load_matching_audit_snapshot(
        paths,
        &slug,
        &opts.build_input,
        opts.audit_file.as_deref(),
        &effective_milestone,
    )?;

    let effective_profile = opts
        .profile
        .as_deref()
        .or_else(|| {
            let p = spec.meta.profile.trim();
            if p.is_empty() { None } else { Some(p) }
        })
        .or_else(|| cached_audit.as_ref().map(|(r, _)| r.profile.as_str()))
        .unwrap_or(&guardrails.default_profile)
        .to_string();

    let guardrail_profile = guardrails.get(&effective_profile)?;
    let floors = guardrail_profile
        .survivability_for_milestone(&effective_milestone)?
        .clone();

    let cached_pass4 = cached_audit.and_then(|(audit_report, src_label)| {
        audit_report.pass4_survivability.map(|p4| (p4, src_label))
    });
    let needs_live_worker = !opts.no_eval && cached_pass4.is_none();

    Ok(PreparedDeathLog {
        build_source,
        spec,
        slug,
        effective_milestone,
        milestone_context,
        effective_profile,
        floors,
        cached_pass4,
        needs_live_worker,
    })
}

fn resolve_death_slug(opts: &DeathLogOptions, spec: &BuildSpec) -> Result<String> {
    let raw_slug = opts
        .slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            let s = spec.meta.slug.trim();
            (!s.is_empty()).then(|| s.to_string())
        })
        .or_else(|| {
            let path = Path::new(opts.build_input.trim());
            path.is_file()
                .then(|| path.file_stem()?.to_str())
                .flatten()
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "unnamed-build".to_string());
    validate_slug(&raw_slug)
}

fn load_matching_audit_snapshot(
    paths: &WorkspacePaths,
    slug: &str,
    build_input: &str,
    explicit_audit_file: Option<&Path>,
    effective_milestone: &str,
) -> Result<Option<(AuditReport, String)>> {
    if let Some(audit_path) = explicit_audit_file {
        let text = fs::read_to_string(audit_path)
            .with_context(|| format!("failed to read audit file {}", audit_path.display()))?;
        let report: AuditReport = serde_json::from_str(&text).with_context(|| {
            format!(
                "failed to parse AuditReport JSON from {}",
                audit_path.display()
            )
        })?;
        if !report.milestone.eq_ignore_ascii_case(effective_milestone) {
            warn!(
                audit_file = %audit_path.display(),
                audit_milestone = %report.milestone,
                effective_milestone = %effective_milestone,
                "ignoring --audit-file snapshot because its milestone does not match effective_milestone"
            );
            return Ok(None);
        }
        return Ok(Some((report, "audit_file".to_string())));
    }

    if crate::character::is_live_spec_path(build_input) {
        return Ok(None);
    }

    let build_mtime = Path::new(build_input.trim())
        .metadata()
        .ok()
        .filter(|m| m.is_file())
        .and_then(|m| m.modified().ok());

    if let Ok(clean_slug) = validate_slug(slug) {
        let build_dir = paths.root.join("builds").join(clean_slug);
        for candidate in ["latest_audit.json", "audit.json"] {
            let p = build_dir.join(candidate);
            if p.is_file() {
                if let (Some(bm), Ok(cm)) =
                    (build_mtime, fs::metadata(&p).and_then(|m| m.modified()))
                    && cm < bm
                {
                    warn!(
                        cached_audit = %p.display(),
                        "skipping stale cached audit snapshot older than build input"
                    );
                    continue;
                }
                let text = fs::read_to_string(&p)
                    .with_context(|| format!("failed to read cached audit {}", p.display()))?;
                if let Ok(report) = serde_json::from_str::<AuditReport>(&text) {
                    if report.milestone.eq_ignore_ascii_case(effective_milestone) {
                        return Ok(Some((report, "cached_audit".to_string())));
                    }
                    warn!(
                        cached_audit = %p.display(),
                        cached_milestone = %report.milestone,
                        effective_milestone = %effective_milestone,
                        "skipping stale cached audit snapshot due to milestone mismatch"
                    );
                }
            }
        }
    }

    Ok(None)
}

fn pass4_worst_score(report: &Pass4SurvivabilityReport) -> (bool, f64) {
    let min_mh = report
        .max_hits
        .iter()
        .map(|m| m.max_hit)
        .filter(|v| v.is_finite())
        .fold(f64::INFINITY, f64::min);
    (report.passed, min_mh)
}

pub(crate) fn evaluate_live_pass4(
    paths: &WorkspacePaths,
    sup: &mut PobSupervisor,
    spec: &BuildSpec,
    milestone_ctx: &MilestoneContext,
    floors: &SurvivabilityFloors,
    resources: &DeathLogResources<'_>,
) -> Result<Pass4SurvivabilityReport> {
    let owned_graph;
    let graph = match resources.graph {
        Some(g) => g,
        None => {
            owned_graph = PassiveGraph::load_cached_from_workspace(paths)?;
            owned_graph.as_ref()
        }
    };
    let owned_db;
    let db = match resources.db {
        Some(d) => d,
        None => {
            owned_db = IndexDb::open_readonly(&default_db_path(paths)).with_context(|| {
                "failed to open data/poe2.db for live Pass 4 cross-reference (run `poe2lab ingest` or pass --no-eval)"
            })?;
            &owned_db
        }
    };
    let owned_keys;
    let keys = match resources.keys {
        Some(k) => k,
        None => {
            owned_keys = OutputKeyRegistry::load_from_workspace(paths)?;
            &owned_keys
        }
    };

    let xml = buildspec_to_xml(spec, milestone_ctx)
        .context("failed to render BuildSpec XML for Pass 4 death-log cross-reference")?;
    sup.ensure_loaded_xml(&xml)
        .context("PoB2 worker load failed during death-log Pass 4 cross-reference")?;
    let mut worst: Option<Pass4SurvivabilityReport> = None;
    for ws in active_weapon_sets_for_spec(spec) {
        let group = primary_skill_group_for_ws(spec, ws);
        let eval_out = sup
            .eval_with_options(Some(ws), Some(group), &PASS4_EVAL_OPTS)
            .with_context(|| format!("PoB2 eval failed on weapon set {ws}"))?;
        let cand = run_pass4_survivability(spec, floors, keys, &eval_out, graph, db)?;
        if worst.as_ref().is_none_or(|prev| {
            let (cp, cm) = pass4_worst_score(&cand);
            let (pp, pm) = pass4_worst_score(prev);
            (!cp && pp) || (cp == pp && cm < pm)
        }) {
            worst = Some(cand);
        }
    }
    worst.ok_or_else(|| anyhow::anyhow!("no active weapon sets available for Pass 4 evaluation"))
}
