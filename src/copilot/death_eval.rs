use std::fs;
use std::io::{BufRead, BufReader};
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use tracing::warn;

use crate::buildspec::{BuildSpec, MilestoneContext, buildspec_to_xml, load_buildspec_input};
use crate::config::WorkspacePaths;
use crate::db::{IndexDb, default_db_path};
use crate::guardrails::{
    AuditReport, GuardrailsFile, MilestonesFile, OutputKeyRegistry, Pass4SurvivabilityReport,
    SurvivabilityFloors, primary_skill_group_for_ws, run_pass4_survivability,
};
use crate::pob::{EvalRequestOptions, PobSupervisor};
use crate::tree::PassiveGraph;

use super::death_log::{
    DeathDamageKind, DeathDamageType, DeathHistorySummary, DeathLogOptions, FloorRelevance,
    validate_slug,
};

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
    "LifeRegenRecovery",
    "EnergyShieldRegenRecovery",
    "EnergyShieldRecharge",
    "LifeRecharge",
    "LifeLeechRateTotal",
    "EnergyShieldLeechRateTotal",
    "LifeFlaskRecovery",
    "StunAvoidChance",
    "StunThreshold",
    "AilmentThreshold",
    "FreezeAvoidChance",
    "BleedAvoidChance",
    "PoisonAvoidChance",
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
    pub milestones: Option<&'a MilestonesFile>,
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
            if s.is_empty() {
                None
            } else {
                Some(s.to_string())
            }
        })
        .or_else(|| {
            let path = Path::new(opts.build_input.trim());
            if path.is_file() {
                path.file_stem()
                    .and_then(|s| s.to_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            } else {
                None
            }
        })
        .unwrap_or_else(|| "unnamed-build".to_string());
    validate_slug(&raw_slug)
}

fn load_matching_audit_snapshot(
    paths: &WorkspacePaths,
    slug: &str,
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

    if let Ok(clean_slug) = validate_slug(slug) {
        let build_dir = paths.root.join("builds").join(clean_slug);
        for candidate in ["latest_audit.json", "audit.json"] {
            let p = build_dir.join(candidate);
            if p.is_file() {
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
            owned_graph = PassiveGraph::load_from_workspace(paths)?;
            &owned_graph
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
    let primary_ws = spec.character.weapon_set.clamp(1, 3);
    let primary_group = primary_skill_group_for_ws(spec, primary_ws);
    let eval_out = sup
        .eval_with_options(Some(primary_ws), Some(primary_group), &PASS4_EVAL_OPTS)
        .with_context(|| format!("PoB2 eval failed on weapon set {primary_ws}"))?;
    run_pass4_survivability(spec, floors, keys, &eval_out, graph, db)
}

#[derive(Deserialize)]
struct DeathSummaryRow {
    damage_type: DeathDamageType,
    kind: DeathDamageKind,
    #[serde(default)]
    implicated_floors: Vec<ImplicatedFloorSummary>,
}

#[derive(Deserialize)]
struct ImplicatedFloorSummary {
    floor_key: String,
    relevance: FloorRelevance,
}

/// Stream a `deaths.jsonl` file using a minimal projection struct so summary aggregation skips
/// full `DeathLogEntry` prose/notes allocations.
pub fn summarize_death_history_from_path(log_path: &Path) -> Result<DeathHistorySummary> {
    if !log_path.is_file() {
        return Ok(DeathHistorySummary::default());
    }
    let file = fs::File::open(log_path)
        .with_context(|| format!("failed to read death log {}", log_path.display()))?;
    let mut reader = BufReader::new(file);
    let mut line = String::new();
    let mut line_no = 0usize;
    let mut summary = DeathHistorySummary::default();
    loop {
        line.clear();
        let bytes = reader
            .read_line(&mut line)
            .with_context(|| format!("failed to read death log {}", log_path.display()))?;
        if bytes == 0 {
            break;
        }
        line_no += 1;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parsed: DeathSummaryRow = serde_json::from_str(trimmed).with_context(|| {
            format!("invalid JSONL record at {}:{}", log_path.display(), line_no)
        })?;
        summary.total_deaths += 1;
        *summary
            .by_damage_type
            .entry(parsed.damage_type.as_str().to_string())
            .or_insert(0) += 1;
        *summary
            .by_kind
            .entry(parsed.kind.as_str().to_string())
            .or_insert(0) += 1;
        for f in parsed.implicated_floors {
            if f.relevance == FloorRelevance::Primary {
                *summary.by_primary_floor.entry(f.floor_key).or_insert(0) += 1;
            }
        }
    }
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::copilot::{
        DeathLogEntry, DeathLogOptions, finish_death_log, read_death_entries,
        summarize_death_history,
    };

    #[test]
    fn prepare_death_log_and_streaming_summary_match_full_entries() {
        let paths = WorkspacePaths::discover(Some(Path::new(env!("CARGO_MANIFEST_DIR"))))
            .expect("workspace paths");
        let spec_path = paths
            .root
            .join("tests/fixtures/regress/shadow_infiltrator_endgame.toml")
            .display()
            .to_string();
        let tmp = tempfile::tempdir().expect("tempdir");
        let log_file = tmp.path().join("deaths.jsonl");

        let opts_no_eval = DeathLogOptions {
            build_input: spec_path.clone(),
            damage_type: DeathDamageType::Bleed,
            kind: DeathDamageKind::Dot,
            source: "Map Boss".to_string(),
            area_mods: vec!["Less recovery".to_string()],
            notes: Some("stood in bleed".to_string()),
            profile: None,
            milestone: None,
            slug: Some("projection-test".to_string()),
            audit_file: None,
            log_file: Some(log_file.clone()),
            no_eval: true,
        };
        let prep_no_eval = prepare_death_log(&paths, &opts_no_eval).expect("prepare no_eval");
        assert!(!prep_no_eval.needs_live_worker());
        let rep1 = finish_death_log(
            &paths,
            None,
            &opts_no_eval,
            prep_no_eval,
            &DeathLogResources::default(),
        )
        .expect("finish first death");

        let mut opts_live = opts_no_eval.clone();
        opts_live.no_eval = false;
        opts_live.damage_type = DeathDamageType::Fire;
        opts_live.kind = DeathDamageKind::Hit;
        let prep_live = prepare_death_log(&paths, &opts_live).expect("prepare live");
        assert!(prep_live.needs_live_worker());

        let rep2 = finish_death_log(
            &paths,
            None,
            &opts_live,
            prep_live,
            &DeathLogResources::default(),
        )
        .expect("finish second death");

        let full_entries: Vec<DeathLogEntry> =
            read_death_entries(&log_file).expect("read full death entries");
        assert_eq!(full_entries.len(), 2);
        let expected = summarize_death_history(&full_entries);
        let projected = summarize_death_history_from_path(&log_file).expect("projected summary");
        assert_eq!(projected, expected);
        assert_eq!(rep2.history, expected);
        assert_eq!(rep1.history.total_deaths, 1);
    }
}
