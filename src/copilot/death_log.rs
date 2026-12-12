use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::buildspec::{BuildSpec, buildspec_to_xml, load_buildspec_input};
use crate::config::WorkspacePaths;
use crate::db::{IndexDb, default_db_path};
use crate::guardrails::{
    AuditReport, GuardrailsFile, MaxHitCheck, MilestonesFile, OutputKeyRegistry,
    Pass4SurvivabilityReport, ResistCheck, SurvivabilityFloors, primary_skill_group_for_ws,
    run_pass4_survivability,
};
use crate::pob::PobSupervisor;
use crate::tree::PassiveGraph;

pub const DEATH_LOG_SCHEMA_VERSION: u32 = 1;

/// Damage type classification for a logged death event (§6.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeathDamageType {
    Physical,
    Fire,
    Cold,
    Lightning,
    Chaos,
    Elemental,
    Bleed,
    Poison,
    Ignite,
    Freeze,
    Stun,
    Mixed,
    Unknown,
}

impl DeathDamageType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Physical => "physical",
            Self::Fire => "fire",
            Self::Cold => "cold",
            Self::Lightning => "lightning",
            Self::Chaos => "chaos",
            Self::Elemental => "elemental",
            Self::Bleed => "bleed",
            Self::Poison => "poison",
            Self::Ignite => "ignite",
            Self::Freeze => "freeze",
            Self::Stun => "stun",
            Self::Mixed => "mixed",
            Self::Unknown => "unknown",
        }
    }
}

impl FromStr for DeathDamageType {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "physical" | "phys" => Ok(Self::Physical),
            "fire" => Ok(Self::Fire),
            "cold" => Ok(Self::Cold),
            "lightning" | "light" => Ok(Self::Lightning),
            "chaos" => Ok(Self::Chaos),
            "elemental" | "elem" => Ok(Self::Elemental),
            "bleed" | "bleeding" => Ok(Self::Bleed),
            "poison" => Ok(Self::Poison),
            "ignite" | "burn" | "burning" => Ok(Self::Ignite),
            "freeze" | "frozen" => Ok(Self::Freeze),
            "stun" | "stunned" => Ok(Self::Stun),
            "mixed" => Ok(Self::Mixed),
            "unknown" => Ok(Self::Unknown),
            other => bail!(
                "invalid --damage-type '{other}' (expected physical, fire, cold, lightning, chaos, elemental, bleed, poison, ignite, freeze, stun, mixed, or unknown)"
            ),
        }
    }
}

/// Whether the fatal damage was a direct hit or damage over time (§6.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeathDamageKind {
    Hit,
    Dot,
}

impl DeathDamageKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hit => "hit",
            Self::Dot => "dot",
        }
    }
}

impl FromStr for DeathDamageKind {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "hit" | "hits" => Ok(Self::Hit),
            "dot" | "damage_over_time" | "damage-over-time" | "degen" => Ok(Self::Dot),
            other => bail!("invalid --kind '{other}' (expected 'hit' or 'dot')"),
        }
    }
}

/// Relevance of an implicated Pass 4 floor to the logged death.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FloorRelevance {
    Primary,
    Secondary,
}

impl FloorRelevance {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Primary => "primary",
            Self::Secondary => "secondary",
        }
    }
}

/// One Pass 4 survivability floor / defensive layer implicated by a death event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImplicatedFloor {
    /// Canonical Pass 4 floor identifier (e.g. `"phys_max_hit"`, `"elem_max_hit"`, `"chaos_max_hit"`,
    /// `"elem_resist"`, `"elem_overcap"`, `"chaos_resist"`, `"recovery"`, `"ailment:bleed"`).
    pub floor_key: String,
    /// Human-readable defensive layer label.
    pub layer: String,
    pub relevance: FloorRelevance,
    /// Profile floor requirement from `profiles/guardrails.toml`.
    pub floor_requirement: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub floor_value: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "opt_json_f64"
    )]
    pub current_value: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub floor_passed: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub finding_codes: Vec<String>,
    pub rationale: String,
}

/// One JSONL record written to `builds/<slug>/deaths.jsonl` (§6.8).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeathLogEntry {
    pub schema_version: u32,
    pub timestamp_utc: String,
    pub build_slug: String,
    pub build_input: String,
    pub profile: String,
    pub milestone: String,
    pub damage_type: DeathDamageType,
    pub kind: DeathDamageKind,
    pub source: String,
    #[serde(default)]
    pub area_mods: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    pub implicated_floors: Vec<ImplicatedFloor>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub area_mod_factors: Vec<String>,
    pub audit_source: String,
    pub recommendation: String,
}

/// Aggregated statistics across all entries currently recorded in `builds/<slug>/deaths.jsonl`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeathHistorySummary {
    pub total_deaths: usize,
    pub by_damage_type: BTreeMap<String, usize>,
    pub by_kind: BTreeMap<String, usize>,
    pub by_primary_floor: BTreeMap<String, usize>,
}

/// Full report returned by `poe2lab death-log`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeathLogReport {
    pub log_path: String,
    pub entry: DeathLogEntry,
    pub history: DeathHistorySummary,
}

/// Options for logging a death event via [`record_death`] or [`record_death_with_supervisor`].
#[derive(Debug, Clone)]
pub struct DeathLogOptions {
    pub build_input: String,
    pub damage_type: DeathDamageType,
    pub kind: DeathDamageKind,
    pub source: String,
    pub area_mods: Vec<String>,
    pub notes: Option<String>,
    pub profile: Option<String>,
    pub milestone: Option<String>,
    pub slug: Option<String>,
    /// Optional explicit path to a previously generated `poe2lab audit --json` report.
    pub audit_file: Option<PathBuf>,
    /// Optional explicit JSONL log destination (defaults to `<workspace>/builds/<slug>/deaths.jsonl`).
    pub log_file: Option<PathBuf>,
    /// Skip live PoB2 Pass 4 evaluation when no cached audit file is present (maps against profile floors only).
    pub no_eval: bool,
}

/// Normalize raw `--area-mods` CLI entries (supports repeated flags and comma/semicolon-separated strings).
pub fn parse_area_mods(raw_mods: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for entry in raw_mods {
        for part in split_area_mod_list(entry) {
            let trimmed = part.trim();
            if !trimmed.is_empty() {
                out.push(trimmed.to_string());
            }
        }
    }
    out
}

fn split_area_mod_list(s: &str) -> Vec<&str> {
    let bytes = s.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0;
    for (idx, &b) in bytes.iter().enumerate() {
        let is_sep = b == b';'
            || (b == b','
                && !(idx > 0
                    && idx + 1 < bytes.len()
                    && bytes[idx - 1].is_ascii_digit()
                    && bytes[idx + 1].is_ascii_digit()));
        if is_sep {
            parts.push(&s[start..idx]);
            start = idx + 1;
        }
    }
    parts.push(&s[start..]);
    parts
}

/// Returns the default death-log JSONL path for `slug`: `<workspace>/builds/<slug>/deaths.jsonl`.
pub fn default_death_log_path(paths: &WorkspacePaths, slug: &str) -> Result<PathBuf> {
    let clean = validate_slug(slug)?;
    Ok(paths.root.join("builds").join(clean).join("deaths.jsonl"))
}

/// Validate a build slug used as a directory component under `builds/`.
pub fn validate_slug(slug: &str) -> Result<String> {
    let trimmed = slug.trim();
    if trimmed.is_empty() {
        bail!("build slug must not be empty");
    }
    if trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
    {
        bail!("invalid build slug '{trimmed}': must be a single path-safe directory name");
    }
    Ok(trimmed.to_string())
}

/// Resolve the path-safe build slug consistently across [`record_death`] and
/// [`record_death_with_supervisor`] (`docs/AUDIT.md` H23, L4).
///
/// Only uses `Path::file_stem()` when `opts.build_input` actually points to an existing file on
/// disk so raw PoB2 share codes or inline XML never trigger `ENAMETOOLONG` or path-separator errors.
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

/// Record a death event, cross-referencing cached audit Pass 4 data or an active [`PobSupervisor`],
/// appending the JSONL record to `builds/<slug>/deaths.jsonl`, and returning the structured report.
pub fn record_death_with_supervisor(
    paths: &WorkspacePaths,
    sup: Option<&mut PobSupervisor>,
    opts: &DeathLogOptions,
) -> Result<DeathLogReport> {
    if opts.source.trim().is_empty() {
        bail!("--source must not be empty");
    }

    let loaded = load_buildspec_input(&opts.build_input, opts.milestone.as_deref(), Some(paths))?;
    let build_source = loaded.source;
    let spec = loaded.spec;
    let slug = resolve_death_slug(opts, &spec)?;

    let guardrails = GuardrailsFile::load_from_workspace(paths)?;
    let milestones = MilestonesFile::load_from_workspace(paths)?;
    let effective_milestone = loaded.milestone;

    // 1. Check explicit --audit-file or cached builds/<slug>/{latest_audit,audit}.json first,
    //    requiring `cached_audit.milestone == effective_milestone` so stale caches from another
    //    milestone are never cross-referenced (H23).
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
    let floors = guardrail_profile.survivability_for_milestone(&effective_milestone)?;
    let milestone_profile = milestones.get(&effective_milestone)?;

    // 2. Obtain Pass 4 snapshot (audit_file -> cached_audit -> live_pass4 -> profile_floors_only).
    let (pass4_opt, audit_source) = if let Some((audit_report, src_label)) = cached_audit
        && let Some(p4) = audit_report.pass4_survivability
    {
        (Some(p4), src_label)
    } else if !opts.no_eval {
        if let Some(supervisor) = sup {
            let p4 = evaluate_live_pass4(
                paths,
                supervisor,
                &spec,
                milestone_profile,
                floors,
            )?;
            (Some(p4), "live_pass4".to_string())
        } else {
            (None, "profile_floors_only".to_string())
        }
    } else {
        (None, "profile_floors_only".to_string())
    };

    let area_mods = parse_area_mods(&opts.area_mods);
    let (implicated_floors, area_mod_factors, recommendation) = map_death_to_pass4_floors(
        opts.damage_type,
        opts.kind,
        &area_mods,
        &effective_profile,
        &effective_milestone,
        floors,
        pass4_opt.as_ref(),
    );

    let entry = DeathLogEntry {
        schema_version: DEATH_LOG_SCHEMA_VERSION,
        timestamp_utc: current_utc_timestamp(),
        build_slug: slug.clone(),
        build_input: build_source,
        profile: effective_profile,
        milestone: effective_milestone,
        damage_type: opts.damage_type,
        kind: opts.kind,
        source: opts.source.trim().to_string(),
        area_mods,
        notes: opts
            .notes
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        implicated_floors,
        area_mod_factors,
        audit_source,
        recommendation,
    };

    let log_path = match &opts.log_file {
        Some(p) => p.clone(),
        None => default_death_log_path(paths, &slug)?,
    };

    append_death_entry(&log_path, &entry)?;
    let all_entries = read_death_entries(&log_path)?;
    let history = summarize_death_history(&all_entries);

    Ok(DeathLogReport {
        log_path: log_path.display().to_string(),
        entry,
        history,
    })
}

/// Top-level convenience entry point for `poe2lab death-log`.
///
/// Only spawns a [`PobSupervisor`] if no matching-milestone cached audit JSON with Pass 4 data
/// exists and `opts.no_eval` is false.
pub fn record_death(
    paths: &WorkspacePaths,
    opts: &DeathLogOptions,
    boot_timeout: Duration,
    request_timeout: Duration,
) -> Result<DeathLogReport> {
    // Avoid booting LuaJIT when a matching cached audit JSON is available or `--no-eval` is requested.
    // Uses the exact same slug resolution (including `Path::is_file()`-gated `file_stem()`) and
    // milestone check as `record_death_with_supervisor` (H23, L4).
    let needs_live_worker = if opts.no_eval {
        false
    } else {
        let loaded =
            load_buildspec_input(&opts.build_input, opts.milestone.as_deref(), Some(paths))?;
        let slug = resolve_death_slug(opts, &loaded.spec)?;
        match load_matching_audit_snapshot(
            paths,
            &slug,
            opts.audit_file.as_deref(),
            &loaded.milestone,
        )? {
            Some((report, _)) => report.pass4_survivability.is_none(),
            None => true,
        }
    };

    if needs_live_worker {
        let mut sup = PobSupervisor::new(paths.clone(), boot_timeout, request_timeout)?;
        let res = record_death_with_supervisor(paths, Some(&mut sup), opts);
        let _ = sup.shutdown();
        res
    } else {
        record_death_with_supervisor(paths, None, opts)
    }
}

fn evaluate_live_pass4(
    paths: &WorkspacePaths,
    sup: &mut PobSupervisor,
    spec: &crate::buildspec::BuildSpec,
    milestone_profile: &crate::guardrails::MilestoneProfile,
    floors: &SurvivabilityFloors,
) -> Result<Pass4SurvivabilityReport> {
    let graph = PassiveGraph::load_from_workspace(paths)?;
    let db = IndexDb::open_readonly(&default_db_path(paths)).with_context(|| {
        "failed to open data/poe2.db for live Pass 4 cross-reference (run `poe2lab ingest` or pass --no-eval)"
    })?;
    let keys = OutputKeyRegistry::load_from_workspace(paths)?;
    let milestone_ctx = milestone_profile.to_milestone_context();
    let xml = buildspec_to_xml(spec, &milestone_ctx)
        .context("failed to render BuildSpec XML for Pass 4 death-log cross-reference")?;
    sup.load_xml(&xml)
        .context("PoB2 worker load failed during death-log Pass 4 cross-reference")?;
    let primary_ws = spec.character.weapon_set.clamp(1, 3);
    let primary_group = primary_skill_group_for_ws(spec, primary_ws);
    let eval_out = sup
        .eval(Some(primary_ws), Some(primary_group))
        .with_context(|| format!("PoB2 eval failed on weapon set {primary_ws}"))?;
    run_pass4_survivability(spec, floors, &keys, &eval_out, &graph, &db)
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
        let report: AuditReport = serde_json::from_str(&text)
            .with_context(|| format!("failed to parse AuditReport JSON from {}", audit_path.display()))?;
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

/// Append a single JSONL record to `log_path`, creating parent directories if needed.
pub fn append_death_entry(log_path: &Path, entry: &DeathLogEntry) -> Result<()> {
    if let Some(parent) = log_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create directory {}", parent.display()))?;
    }
    let line = serde_json::to_string(entry).context("failed to serialize DeathLogEntry to JSON")?;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
        .with_context(|| format!("failed to open {} for append", log_path.display()))?;
    writeln!(file, "{line}")
        .with_context(|| format!("failed to write death entry to {}", log_path.display()))?;
    file.flush()
        .with_context(|| format!("failed to flush {}", log_path.display()))?;
    Ok(())
}

/// Read and parse every JSONL record from `log_path`.
pub fn read_death_entries(log_path: &Path) -> Result<Vec<DeathLogEntry>> {
    if !log_path.is_file() {
        return Ok(Vec::new());
    }
    let raw = fs::read_to_string(log_path)
        .with_context(|| format!("failed to read death log {}", log_path.display()))?;
    let mut out = Vec::new();
    for (idx, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parsed: DeathLogEntry = serde_json::from_str(trimmed).with_context(|| {
            format!(
                "invalid JSONL record at {}:{}",
                log_path.display(),
                idx + 1
            )
        })?;
        out.push(parsed);
    }
    Ok(out)
}

/// Aggregate logged death entries into counts by damage type, hit/dot kind, and primary floor.
pub fn summarize_death_history(entries: &[DeathLogEntry]) -> DeathHistorySummary {
    let mut summary = DeathHistorySummary {
        total_deaths: entries.len(),
        ..Default::default()
    };
    for e in entries {
        *summary
            .by_damage_type
            .entry(e.damage_type.as_str().to_string())
            .or_insert(0) += 1;
        *summary
            .by_kind
            .entry(e.kind.as_str().to_string())
            .or_insert(0) += 1;
        for f in &e.implicated_floors {
            if f.relevance == FloorRelevance::Primary {
                *summary
                    .by_primary_floor
                    .entry(f.floor_key.clone())
                    .or_insert(0) += 1;
            }
        }
    }
    summary
}

// ---------------------------------------------------------------------------
// Death event -> Pass 4 survivability floor mapping (§6.6, §6.8)
// ---------------------------------------------------------------------------

/// Maps a death event (`damage_type`, `kind`, `area_mods`) against Pass 4 survivability floors
/// and (when available) the build's latest [`Pass4SurvivabilityReport`].
pub fn map_death_to_pass4_floors(
    damage_type: DeathDamageType,
    kind: DeathDamageKind,
    area_mods: &[String],
    profile_name: &str,
    milestone_name: &str,
    floors: &SurvivabilityFloors,
    pass4: Option<&Pass4SurvivabilityReport>,
) -> (Vec<ImplicatedFloor>, Vec<String>, String) {
    let mod_flags = analyze_area_mods(area_mods);
    let mut implicated: Vec<ImplicatedFloor> = Vec::new();

    match damage_type {
        DeathDamageType::Physical => match kind {
            DeathDamageKind::Hit => {
                implicated.push(implicate_phys_max_hit(
                    FloorRelevance::Primary,
                    floors,
                    pass4,
                    "Physical hit deaths directly test PhysicalMaximumHitTaken (Armour, PDR, Life/ES pool, block, crit mitigation).",
                ));
                implicated.push(implicate_ailment(
                    "stun",
                    FloorRelevance::Secondary,
                    floors,
                    pass4,
                    "Large physical hits can stun-lock characters without sufficient Stun Threshold or a Stone Charm.",
                ));
            }
            DeathDamageKind::Dot => {
                implicated.push(implicate_recovery(
                    FloorRelevance::Primary,
                    floors,
                    pass4,
                    "Physical DoTs bypass Armour and test sustained Life/ES recovery per second and net regen.",
                ));
                implicated.push(implicate_ailment(
                    "bleed",
                    FloorRelevance::Primary,
                    floors,
                    pass4,
                    "Physical DoT deaths in PoE 2 are commonly Bleeding — verify Staunching Charm or Bleed immunity.",
                ));
                implicated.push(implicate_phys_max_hit(
                    FloorRelevance::Secondary,
                    floors,
                    pass4,
                    "Initial hit magnitude scales Bleed size; raw Life+ES pool buys reaction time.",
                ));
            }
        },
        DeathDamageType::Bleed => {
            implicated.push(implicate_ailment(
                "bleed",
                FloorRelevance::Primary,
                floors,
                pass4,
                "Bleed deaths directly implicate the Pass 4 Bleed answer (Staunching Charm, BleedAvoidChance, or Chaos Inoculation).",
            ));
            implicated.push(implicate_recovery(
                FloorRelevance::Primary,
                floors,
                pass4,
                "Sustained recovery per second and net regeneration counter Bleed damage over time.",
            ));
            implicated.push(implicate_phys_max_hit(
                FloorRelevance::Secondary,
                floors,
                pass4,
                "Physical hit mitigation reduces the initial hit that inflicts Bleed (Armour does not reduce the Bleed DoT itself).",
            ));
        }
        DeathDamageType::Fire => {
            push_elemental_implications(
                "Fire",
                kind,
                mod_flags.resist_pressure,
                floors,
                pass4,
                &mut implicated,
            );
            if kind == DeathDamageKind::Dot {
                implicated.push(implicate_ailment(
                    "ignite",
                    FloorRelevance::Secondary,
                    floors,
                    pass4,
                    "Fire DoT deaths often stem from Ignite / burning ground — check Dousing Charm or ailment duration reduction.",
                ));
            }
        }
        DeathDamageType::Ignite => {
            implicated.push(implicate_recovery(
                FloorRelevance::Primary,
                floors,
                pass4,
                "Ignite damage over time tests sustained recovery rate and net regeneration.",
            ));
            implicated.push(implicate_elem_resist(
                "Fire",
                FloorRelevance::Primary,
                floors,
                pass4,
                "Fire Resistance directly mitigates Ignite damage over time.",
            ));
            implicated.push(implicate_ailment(
                "ignite",
                FloorRelevance::Primary,
                floors,
                pass4,
                "Ignite deaths implicate an ignite/burning mitigation answer (Dousing Charm, reduced ailment duration, or immunity).",
            ));
            implicated.push(implicate_elem_overcap(
                "Fire",
                if mod_flags.resist_pressure {
                    FloorRelevance::Primary
                } else {
                    FloorRelevance::Secondary
                },
                floors,
                pass4,
                "Fire Resistance overcap protects against Exposure / Flammability curses that spike Ignite damage.",
            ));
            implicated.push(implicate_elem_max_hit(
                "Fire",
                FloorRelevance::Secondary,
                floors,
                pass4,
                "Fire Max Hit / effective pool buffers against large igniting hits.",
            ));
        }
        DeathDamageType::Cold => {
            push_elemental_implications(
                "Cold",
                kind,
                mod_flags.resist_pressure,
                floors,
                pass4,
                &mut implicated,
            );
            implicated.push(implicate_ailment(
                "freeze",
                FloorRelevance::Secondary,
                floors,
                pass4,
                "Heavy Cold hits can Freeze — verify Thawing Charm, Ailment Threshold, or Freeze immunity.",
            ));
        }
        DeathDamageType::Freeze => {
            implicated.push(implicate_ailment(
                "freeze",
                FloorRelevance::Primary,
                floors,
                pass4,
                "Freeze deaths directly implicate the Pass 4 Freeze answer (Thawing Charm, FreezeAvoidChance, or Ailment Threshold).",
            ));
            implicated.push(implicate_elem_max_hit(
                "Cold",
                FloorRelevance::Primary,
                floors,
                pass4,
                "Cold hit mitigation reduces Freeze build-up and lethal shatter follow-ups.",
            ));
            implicated.push(implicate_elem_resist(
                "Cold",
                FloorRelevance::Primary,
                floors,
                pass4,
                "Uncapped Cold Resistance sharply increases incoming Cold damage and Freeze buildup.",
            ));
            implicated.push(implicate_elem_overcap(
                "Cold",
                if mod_flags.resist_pressure {
                    FloorRelevance::Primary
                } else {
                    FloorRelevance::Secondary
                },
                floors,
                pass4,
                "Cold Resistance overcap prevents Exposure or curses from dropping you below cap.",
            ));
        }
        DeathDamageType::Lightning => {
            push_elemental_implications(
                "Lightning",
                kind,
                mod_flags.resist_pressure,
                floors,
                pass4,
                &mut implicated,
            );
        }
        DeathDamageType::Elemental => {
            let worst_elem = worst_elemental_type(pass4);
            push_elemental_implications(
                worst_elem,
                kind,
                mod_flags.resist_pressure,
                floors,
                pass4,
                &mut implicated,
            );
        }
        DeathDamageType::Chaos => {
            let es_chaos_note = if pass4.is_some_and(|p| !p.chaos_inoculation && p.recovery.energy_shield > 0.0) {
                " Note: in PoE 2 v1.0 Energy Shield takes 2x Chaos damage (0% bypass)."
            } else {
                ""
            };
            match kind {
                DeathDamageKind::Hit => {
                    implicated.push(implicate_chaos_max_hit(
                        FloorRelevance::Primary,
                        floors,
                        pass4,
                        &format!(
                            "Chaos hit deaths directly test ChaosMaximumHitTaken.{es_chaos_note}"
                        ),
                    ));
                    implicated.push(implicate_chaos_resist(
                        FloorRelevance::Primary,
                        floors,
                        pass4,
                        &format!(
                            "Chaos Resistance cap (or Chaos Inoculation) is the main lever against Chaos bursts.{es_chaos_note}"
                        ),
                    ));
                }
                DeathDamageKind::Dot => {
                    implicated.push(implicate_recovery(
                        FloorRelevance::Primary,
                        floors,
                        pass4,
                        "Chaos DoT deaths test sustained recovery rate and net regeneration.",
                    ));
                    implicated.push(implicate_chaos_resist(
                        FloorRelevance::Primary,
                        floors,
                        pass4,
                        &format!(
                            "Chaos Resistance (or Chaos Inoculation) directly mitigates Chaos DoTs.{es_chaos_note}"
                        ),
                    ));
                    implicated.push(implicate_ailment(
                        "poison",
                        FloorRelevance::Primary,
                        floors,
                        pass4,
                        "Chaos DoT deaths often involve stacking Poison — verify Antidote Charm, Poison avoidance, or CI.",
                    ));
                    implicated.push(implicate_chaos_max_hit(
                        FloorRelevance::Secondary,
                        floors,
                        pass4,
                        &format!(
                            "Chaos Max Hit reflects effective pool vs Chaos damage.{es_chaos_note}"
                        ),
                    ));
                }
            }
        }
        DeathDamageType::Poison => {
            implicated.push(implicate_ailment(
                "poison",
                FloorRelevance::Primary,
                floors,
                pass4,
                "Poison deaths directly implicate the Pass 4 Poison answer (Antidote Charm, PoisonAvoidChance, or Chaos Inoculation).",
            ));
            implicated.push(implicate_recovery(
                FloorRelevance::Primary,
                floors,
                pass4,
                "Sustained recovery per second counters stacking Poison DoTs.",
            ));
            implicated.push(implicate_chaos_resist(
                FloorRelevance::Primary,
                floors,
                pass4,
                "Chaos Resistance mitigates Poison damage (and Chaos Inoculation grants full immunity).",
            ));
            implicated.push(implicate_chaos_max_hit(
                FloorRelevance::Secondary,
                floors,
                pass4,
                "Chaos Max Hit indicates total Chaos pool margin.",
            ));
        }
        DeathDamageType::Stun => {
            implicated.push(implicate_ailment(
                "stun",
                FloorRelevance::Primary,
                floors,
                pass4,
                "Stun deaths directly implicate the Pass 4 Stun answer (Stone Charm, Stun Threshold, or StunAvoidChance).",
            ));
            implicated.push(implicate_phys_max_hit(
                FloorRelevance::Primary,
                floors,
                pass4,
                "Large hits drive stun build-up and follow-up damage while stunned.",
            ));
        }
        DeathDamageType::Mixed | DeathDamageType::Unknown => {
            if kind == DeathDamageKind::Dot {
                implicated.push(implicate_recovery(
                    FloorRelevance::Primary,
                    floors,
                    pass4,
                    "Mixed/unknown DoT deaths point primarily to sustained recovery rate and net regeneration.",
                ));
            }
            // Implicate lowest max-hit layer plus physical/elemental/chaos overview.
            implicated.push(implicate_phys_max_hit(
                if kind == DeathDamageKind::Hit {
                    FloorRelevance::Primary
                } else {
                    FloorRelevance::Secondary
                },
                floors,
                pass4,
                "Check Physical Max Hit when damage source is mixed or unknown.",
            ));
            let worst_elem = worst_elemental_type(pass4);
            implicated.push(implicate_elem_max_hit(
                worst_elem,
                if kind == DeathDamageKind::Hit {
                    FloorRelevance::Primary
                } else {
                    FloorRelevance::Secondary
                },
                floors,
                pass4,
                "Check lowest Elemental Max Hit when damage source is mixed or unknown.",
            ));
            implicated.push(implicate_chaos_max_hit(
                FloorRelevance::Secondary,
                floors,
                pass4,
                "Check Chaos Max Hit when damage source is mixed or unknown.",
            ));
        }
    }

    // Add area-mod-driven secondary floors if not already implicated.
    if mod_flags.recovery_pressure
        && !implicated.iter().any(|f| f.floor_key == "recovery")
    {
        implicated.push(implicate_recovery(
            FloorRelevance::Secondary,
            floors,
            pass4,
            "Area modifiers penalize regeneration/recovery, turning multi-hit sequences lethal.",
        ));
    }
    if mod_flags.resist_pressure
        && !implicated.iter().any(|f| f.floor_key == "elem_overcap")
    {
        let worst_elem = worst_elemental_type(pass4);
        implicated.push(implicate_elem_overcap(
            worst_elem,
            FloorRelevance::Secondary,
            floors,
            pass4,
            "Area modifiers reduce/penetrate resistances — elemental overcap is critical.",
        ));
    }

    let recommendation = build_recommendation(
        damage_type,
        kind,
        profile_name,
        milestone_name,
        &implicated,
        &mod_flags.factors,
    );

    (implicated, mod_flags.factors, recommendation)
}

fn push_elemental_implications(
    elem: &str,
    kind: DeathDamageKind,
    resist_pressure: bool,
    floors: &SurvivabilityFloors,
    pass4: Option<&Pass4SurvivabilityReport>,
    out: &mut Vec<ImplicatedFloor>,
) {
    let overcap_rel = if resist_pressure {
        FloorRelevance::Primary
    } else {
        FloorRelevance::Secondary
    };

    match kind {
        DeathDamageKind::Hit => {
            out.push(implicate_elem_max_hit(
                elem,
                FloorRelevance::Primary,
                floors,
                pass4,
                &format!(
                    "{elem} hit deaths directly test {elem}MaximumHitTaken against the Pass 4 elemental max-hit floor."
                ),
            ));
            out.push(implicate_elem_resist(
                elem,
                FloorRelevance::Primary,
                floors,
                pass4,
                &format!("Uncapped {elem} Resistance multiplies incoming {elem} hit damage."),
            ));
            out.push(implicate_elem_overcap(
                elem,
                overcap_rel,
                floors,
                pass4,
                &format!(
                    "{elem} Resistance overcap buffers against Exposure, Elemental Weakness curses, and resist-shred effects."
                ),
            ));
        }
        DeathDamageKind::Dot => {
            out.push(implicate_recovery(
                FloorRelevance::Primary,
                floors,
                pass4,
                &format!(
                    "{elem} DoT deaths test sustained recovery rate and net regeneration against ongoing damage."
                ),
            ));
            out.push(implicate_elem_resist(
                elem,
                FloorRelevance::Primary,
                floors,
                pass4,
                &format!("{elem} Resistance directly mitigates {elem} damage over time."),
            ));
            out.push(implicate_elem_overcap(
                elem,
                overcap_rel,
                floors,
                pass4,
                &format!(
                    "{elem} Resistance overcap protects DoT mitigation under Exposure or curses."
                ),
            ));
            out.push(implicate_elem_max_hit(
                elem,
                FloorRelevance::Secondary,
                floors,
                pass4,
                &format!("{elem} Max Hit reflects effective pool buffer against heavy {elem} ticks."),
            ));
        }
    }
}

fn worst_elemental_type(pass4: Option<&Pass4SurvivabilityReport>) -> &'static str {
    let Some(p4) = pass4 else {
        return "Fire";
    };
    let mut best: (&'static str, f64) = ("Fire", f64::INFINITY);
    for (name, label) in [
        ("Fire", "Fire"),
        ("Cold", "Cold"),
        ("Lightning", "Lightning"),
    ] {
        if let Some(mh) = find_max_hit(p4, name)
            && mh.max_hit < best.1
        {
            best = (label, mh.max_hit);
        }
    }
    best.0
}

fn find_max_hit<'a>(p4: &'a Pass4SurvivabilityReport, dmg_type: &str) -> Option<&'a MaxHitCheck> {
    p4.max_hits
        .iter()
        .find(|m| m.damage_type.eq_ignore_ascii_case(dmg_type))
}

fn find_resist<'a>(p4: &'a Pass4SurvivabilityReport, dmg_type: &str) -> Option<&'a ResistCheck> {
    p4.resists
        .iter()
        .find(|r| r.damage_type.eq_ignore_ascii_case(dmg_type))
}

fn implicate_phys_max_hit(
    relevance: FloorRelevance,
    floors: &SurvivabilityFloors,
    pass4: Option<&Pass4SurvivabilityReport>,
    rationale: &str,
) -> ImplicatedFloor {
    let (current_value, current_summary, floor_passed, finding_codes) =
        if let Some(p4) = pass4
            && let Some(mh) = find_max_hit(p4, "Physical")
        {
            // Recompute against active profile floors instead of trusting cached `mh.passed` (H23).
            let passed = mh.max_hit + 1e-6 >= floors.phys_max_hit;
            let codes = if passed {
                vec![]
            } else {
                vec!["BELOW_PHYS_MAX_HIT_FLOOR".to_string()]
            };
            (
                Some(mh.max_hit),
                Some(format!(
                    "{:.0} ({:.2}x EnemyDamage {:.0}; Armour={:.0}, Evasion={:.0})",
                    mh.max_hit, mh.max_hit_to_enemy_damage_ratio, mh.enemy_damage, p4.armour, p4.evasion
                )),
                Some(passed),
                codes,
            )
        } else {
            (None, None, None, vec![])
        };

    ImplicatedFloor {
        floor_key: "phys_max_hit".to_string(),
        layer: "Physical Max Hit".to_string(),
        relevance,
        floor_requirement: format!(">= {:.0}", floors.phys_max_hit),
        floor_value: Some(floors.phys_max_hit),
        current_value,
        current_summary,
        floor_passed,
        finding_codes,
        rationale: rationale.to_string(),
    }
}

fn implicate_elem_max_hit(
    elem: &str,
    relevance: FloorRelevance,
    floors: &SurvivabilityFloors,
    pass4: Option<&Pass4SurvivabilityReport>,
    rationale: &str,
) -> ImplicatedFloor {
    let (current_value, current_summary, floor_passed, finding_codes) =
        if let Some(p4) = pass4
            && let Some(mh) = find_max_hit(p4, elem)
        {
            // Recompute against active profile floors instead of trusting cached `mh.passed` (H23).
            let passed = mh.max_hit + 1e-6 >= floors.elem_max_hit;
            let codes = if passed {
                vec![]
            } else {
                vec!["BELOW_ELEM_MAX_HIT_FLOOR".to_string()]
            };
            (
                Some(mh.max_hit),
                Some(format!(
                    "{:.0} ({:.2}x EnemyDamage {:.0})",
                    mh.max_hit, mh.max_hit_to_enemy_damage_ratio, mh.enemy_damage
                )),
                Some(passed),
                codes,
            )
        } else {
            (None, None, None, vec![])
        };

    ImplicatedFloor {
        floor_key: "elem_max_hit".to_string(),
        layer: format!("{elem} Max Hit"),
        relevance,
        floor_requirement: format!(">= {:.0}", floors.elem_max_hit),
        floor_value: Some(floors.elem_max_hit),
        current_value,
        current_summary,
        floor_passed,
        finding_codes,
        rationale: rationale.to_string(),
    }
}

fn implicate_chaos_max_hit(
    relevance: FloorRelevance,
    floors: &SurvivabilityFloors,
    pass4: Option<&Pass4SurvivabilityReport>,
    rationale: &str,
) -> ImplicatedFloor {
    let (current_value, current_summary, floor_passed, finding_codes) =
        if let Some(p4) = pass4
            && let Some(mh) = find_max_hit(p4, "Chaos")
        {
            let is_ci_or_pos_inf =
                p4.chaos_inoculation || (mh.max_hit.is_infinite() && mh.max_hit.is_sign_positive());
            let summary = if is_ci_or_pos_inf {
                "Immune (Chaos Inoculation)".to_string()
            } else {
                format!(
                    "{:.0} ({:.2}x EnemyDamage {:.0})",
                    mh.max_hit, mh.max_hit_to_enemy_damage_ratio, mh.enemy_damage
                )
            };
            // Recompute against active profile floors instead of trusting cached `mh.passed` (H23).
            let passed = is_ci_or_pos_inf || mh.max_hit + 1e-6 >= floors.chaos_max_hit;
            let codes = if passed {
                vec![]
            } else {
                vec!["BELOW_CHAOS_MAX_HIT_FLOOR".to_string()]
            };
            (Some(mh.max_hit), Some(summary), Some(passed), codes)
        } else {
            (None, None, None, vec![])
        };

    ImplicatedFloor {
        floor_key: "chaos_max_hit".to_string(),
        layer: "Chaos Max Hit".to_string(),
        relevance,
        floor_requirement: format!(">= {:.0}", floors.chaos_max_hit),
        floor_value: Some(floors.chaos_max_hit),
        current_value,
        current_summary,
        floor_passed,
        finding_codes,
        rationale: rationale.to_string(),
    }
}

fn implicate_elem_resist(
    elem: &str,
    relevance: FloorRelevance,
    floors: &SurvivabilityFloors,
    pass4: Option<&Pass4SurvivabilityReport>,
    rationale: &str,
) -> ImplicatedFloor {
    let req_str = if floors.elem_capped {
        format!("capped (Missing{elem}Resist == 0)")
    } else {
        format!(">= {:.0}%", floors.elem_resist_min)
    };
    let (current_value, current_summary, floor_passed, finding_codes) =
        if let Some(p4) = pass4
            && let Some(rc) = find_resist(p4, elem)
        {
            let is_capped = rc.capped && rc.missing_resist <= 1e-6;
            let passed = if floors.elem_capped {
                is_capped
            } else {
                rc.resist + 1e-6 >= floors.elem_resist_min
            };
            let codes = if passed {
                vec![]
            } else if floors.elem_capped {
                vec!["UNCAPPED_ELEMENTAL_RESIST".to_string()]
            } else {
                vec!["BELOW_ELEMENTAL_RESIST_FLOOR".to_string()]
            };
            (
                Some(rc.resist),
                Some(format!(
                    "{:.0}% (cap {:.0}%, missing {:.0}%, overcap +{:.0}%)",
                    rc.resist, rc.cap, rc.missing_resist, rc.overcap
                )),
                Some(passed),
                codes,
            )
        } else {
            (None, None, None, vec![])
        };

    ImplicatedFloor {
        floor_key: "elem_resist".to_string(),
        layer: format!("{elem} Resistance"),
        relevance,
        floor_requirement: req_str,
        floor_value: Some(floors.elem_resist_min),
        current_value,
        current_summary,
        floor_passed,
        finding_codes,
        rationale: rationale.to_string(),
    }
}

fn implicate_elem_overcap(
    elem: &str,
    relevance: FloorRelevance,
    floors: &SurvivabilityFloors,
    pass4: Option<&Pass4SurvivabilityReport>,
    rationale: &str,
) -> ImplicatedFloor {
    let (current_value, current_summary, floor_passed, finding_codes) =
        if let Some(p4) = pass4
            && let Some(rc) = find_resist(p4, elem)
        {
            let passed = rc.overcap + 1e-6 >= floors.elem_overcap_min;
            let codes = if passed || floors.elem_overcap_min <= 0.0 {
                vec![]
            } else {
                vec!["BELOW_ELEMENTAL_OVERCAP_FLOOR".to_string()]
            };
            (
                Some(rc.overcap),
                Some(format!("+{:.0}% overcap ({:.0}% / cap {:.0}%)", rc.overcap, rc.resist, rc.cap)),
                Some(passed),
                codes,
            )
        } else {
            (None, None, None, vec![])
        };

    ImplicatedFloor {
        floor_key: "elem_overcap".to_string(),
        layer: format!("{elem} Resistance Overcap"),
        relevance,
        floor_requirement: format!(">= +{:.0}% overcap", floors.elem_overcap_min),
        floor_value: Some(floors.elem_overcap_min),
        current_value,
        current_summary,
        floor_passed,
        finding_codes,
        rationale: rationale.to_string(),
    }
}

fn implicate_chaos_resist(
    relevance: FloorRelevance,
    floors: &SurvivabilityFloors,
    pass4: Option<&Pass4SurvivabilityReport>,
    rationale: &str,
) -> ImplicatedFloor {
    let req_str = if floors.chaos_capped_or_ci {
        "capped (MissingChaosResist == 0) or Chaos Inoculation".to_string()
    } else {
        format!(">= {:.0}% (or Chaos Inoculation)", floors.chaos_resist_min)
    };
    let (current_value, current_summary, floor_passed, finding_codes) =
        if let Some(p4) = pass4
            && let Some(rc) = find_resist(p4, "Chaos")
        {
            let is_capped = rc.capped && rc.missing_resist <= 1e-6;
            let passed = p4.chaos_inoculation
                || if floors.chaos_capped_or_ci {
                    is_capped
                } else {
                    rc.resist + 1e-6 >= floors.chaos_resist_min
                };
            let codes = if passed {
                vec![]
            } else if floors.chaos_capped_or_ci {
                vec!["UNCAPPED_CHAOS_RESIST".to_string()]
            } else {
                vec!["BELOW_CHAOS_RESIST_FLOOR".to_string()]
            };
            let summary = if p4.chaos_inoculation {
                "Chaos Inoculation (Chaos immune)".to_string()
            } else {
                format!(
                    "{:.0}% (cap {:.0}%, missing {:.0}%)",
                    rc.resist, rc.cap, rc.missing_resist
                )
            };
            (Some(rc.resist), Some(summary), Some(passed), codes)
        } else {
            (None, None, None, vec![])
        };

    ImplicatedFloor {
        floor_key: "chaos_resist".to_string(),
        layer: "Chaos Resistance".to_string(),
        relevance,
        floor_requirement: req_str,
        floor_value: Some(floors.chaos_resist_min),
        current_value,
        current_summary,
        floor_passed,
        finding_codes,
        rationale: rationale.to_string(),
    }
}

fn implicate_recovery(
    relevance: FloorRelevance,
    floors: &SurvivabilityFloors,
    pass4: Option<&Pass4SurvivabilityReport>,
    rationale: &str,
) -> ImplicatedFloor {
    let req_str = if floors.min_recovery_pct_of_pool > 0.0 {
        format!(
            ">= {:.1}% of pool/s (net regen >= 0, recovery plan required)",
            floors.min_recovery_pct_of_pool
        )
    } else if floors.require_net_positive_regen || floors.require_recovery_plan {
        "net positive regen + active recovery plan".to_string()
    } else {
        "no hard milestone recovery floor".to_string()
    };

    let (current_value, current_summary, floor_passed, finding_codes) = if let Some(p4) = pass4 {
        let rec = &p4.recovery;
        let mut codes = Vec::new();
        if floors.require_net_positive_regen && rec.net_regen < -1e-6 {
            codes.push("NEGATIVE_NET_REGEN".to_string());
        }
        if floors.require_recovery_plan
            && rec.net_regen <= 0.0
            && (rec.life_leech_rate + rec.es_leech_rate) <= 0.0
            && rec.es_recharge <= 0.0
            && rec.life_flask_recovery <= 0.0
        {
            codes.push("MISSING_RECOVERY_PLAN".to_string());
        }
        if floors.min_recovery_pct_of_pool > 0.0
            && rec.recovery_pct_of_pool + 1e-6 < floors.min_recovery_pct_of_pool
        {
            codes.push("BELOW_RECOVERY_FLOOR".to_string());
        }
        let passed = codes.is_empty();
        let summary = format!(
            "{:.1}%/s ({:.1}/s of {:.0} pool: regen={:.1}, leech={:.1}, es_recharge={:.1}, flask={:.1})",
            rec.recovery_pct_of_pool,
            rec.total_recovery_per_sec,
            rec.primary_pool,
            rec.net_regen,
            rec.life_leech_rate + rec.es_leech_rate,
            rec.es_recharge,
            rec.life_flask_recovery
        );
        (Some(rec.recovery_pct_of_pool), Some(summary), Some(passed), codes)
    } else {
        (None, None, None, vec![])
    };

    ImplicatedFloor {
        floor_key: "recovery".to_string(),
        layer: "Sustained Recovery".to_string(),
        relevance,
        floor_requirement: req_str,
        floor_value: Some(floors.min_recovery_pct_of_pool),
        current_value,
        current_summary,
        floor_passed,
        finding_codes,
        rationale: rationale.to_string(),
    }
}

fn implicate_ailment(
    ailment: &str,
    relevance: FloorRelevance,
    floors: &SurvivabilityFloors,
    pass4: Option<&Pass4SurvivabilityReport>,
    rationale: &str,
) -> ImplicatedFloor {
    let required_by_profile = floors
        .required_ailments
        .iter()
        .any(|a| a.eq_ignore_ascii_case(ailment));
    let req_str = if required_by_profile {
        format!("verified '{ailment}' answer required by Pass 4 profile")
    } else {
        format!("'{ailment}' answer optional at this milestone (recommended after death)")
    };

    let (current_summary, floor_passed, finding_codes) = if let Some(p4) = pass4 {
        if let Some(check) = p4
            .ailment_answers
            .iter()
            .find(|a| a.ailment.eq_ignore_ascii_case(ailment))
        {
            let codes = if check.answered {
                vec![]
            } else if check.source == "missing" {
                vec!["MISSING_AILMENT_ANSWER".to_string()]
            } else {
                vec!["UNVERIFIED_AILMENT_ANSWER".to_string()]
            };
            (
                Some(format!(
                    "{} ({}: {})",
                    if check.answered { "answered" } else { "UNANSWERED" },
                    check.source,
                    check.detail
                )),
                Some(check.answered),
                codes,
            )
        } else {
            (
                Some("not checked in current milestone required_ailments".to_string()),
                None,
                vec![],
            )
        }
    } else {
        (None, None, vec![])
    };

    let title_case = {
        let mut chars = ailment.chars();
        match chars.next() {
            Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
            None => String::new(),
        }
    };

    ImplicatedFloor {
        floor_key: format!("ailment:{}", ailment.to_ascii_lowercase()),
        layer: format!("{title_case} Answer"),
        relevance,
        floor_requirement: req_str,
        floor_value: None,
        current_value: None,
        current_summary,
        floor_passed,
        finding_codes,
        rationale: rationale.to_string(),
    }
}

struct AreaModAnalysis {
    resist_pressure: bool,
    recovery_pressure: bool,
    factors: Vec<String>,
}

fn analyze_area_mods(area_mods: &[String]) -> AreaModAnalysis {
    let mut resist_pressure = false;
    let mut recovery_pressure = false;
    let mut factors = Vec::new();

    for m in area_mods {
        let l = m.to_ascii_lowercase();
        if l.contains("minus max")
            || l.contains("-max")
            || l.contains("maximum resistance")
            || l.contains("exposure")
            || l.contains("elemental weakness")
            || l.contains("vulnerability")
            || l.contains("penetration")
            || l.contains("curse")
        {
            resist_pressure = true;
            factors.push(format!("resist/curse pressure: '{m}'"));
        }
        if l.contains("less recovery")
            || l.contains("reduced recovery")
            || l.contains("cannot regenerate")
            || l.contains("no regen")
            || l.contains("cannot leech")
        {
            recovery_pressure = true;
            factors.push(format!("recovery penalty: '{m}'"));
        }
        if l.contains("critical") || l.contains("crit") {
            factors.push(format!("crit spike multiplier: '{m}'"));
        }
        if l.contains("extra fire")
            || l.contains("extra cold")
            || l.contains("extra lightning")
            || l.contains("extra chaos")
            || l.contains("extra damage")
        {
            factors.push(format!("added enemy damage scaling: '{m}'"));
        }
    }

    AreaModAnalysis {
        resist_pressure,
        recovery_pressure,
        factors,
    }
}

fn build_recommendation(
    damage_type: DeathDamageType,
    kind: DeathDamageKind,
    profile_name: &str,
    milestone_name: &str,
    implicated: &[ImplicatedFloor],
    area_mod_factors: &[String],
) -> String {
    let failing_primary: Vec<&ImplicatedFloor> = implicated
        .iter()
        .filter(|f| f.relevance == FloorRelevance::Primary && f.floor_passed == Some(false))
        .collect();

    if !failing_primary.is_empty() {
        let names: Vec<String> = failing_primary
            .iter()
            .map(|f| format!("{} ({})", f.layer, f.floor_key))
            .collect();
        return format!(
            "Build currently FAILS implicated Pass 4 floor(s) for {profile_name}/{milestone_name}: {}. Upgrade these layers before raising profile thresholds.",
            names.join(", ")
        );
    }

    let passing_primary: Vec<&ImplicatedFloor> = implicated
        .iter()
        .filter(|f| f.relevance == FloorRelevance::Primary && f.floor_passed == Some(true))
        .collect();

    if !passing_primary.is_empty() {
        let names: Vec<&str> = passing_primary
            .iter()
            .map(|f| f.floor_key.as_str())
            .collect();
        if !area_mod_factors.is_empty() {
            return format!(
                "Build PASSED provisional Pass 4 floor(s) ({}) for {profile_name}/{milestone_name}, but lethal area modifiers were active ({}). Re-roll overlapping damage/penetration mods or raise floor margin in profiles/guardrails.toml.",
                names.join(", "),
                area_mod_factors.join("; ")
            );
        }
        return format!(
            "Build PASSED provisional Pass 4 floor(s) ({}) for {profile_name}/{milestone_name} yet died to {} {}. If this recurs in normal content, raise the provisional floor in profiles/guardrails.toml (or switch to the 'relaxed' profile).",
            names.join(", "),
            damage_type.as_str(),
            kind.as_str()
        );
    }

    let primary_keys: Vec<&str> = implicated
        .iter()
        .filter(|f| f.relevance == FloorRelevance::Primary)
        .map(|f| f.floor_key.as_str())
        .collect();
    format!(
        "Implicates Pass 4 floor(s) [{}] for {profile_name}/{milestone_name}; run `poe2lab audit` to compare current build stats against these floors.",
        primary_keys.join(", ")
    )
}

// ---------------------------------------------------------------------------
// Pure-Rust UTC RFC3339 timestamp formatting (no extra crate dependency)
// ---------------------------------------------------------------------------

fn current_utc_timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format_unix_secs_utc(secs)
}

/// Formats a Unix timestamp (seconds since 1970-01-01T00:00:00Z) as ISO-8601 UTC (`YYYY-MM-DDTHH:MM:SSZ`)
/// using Howard Hinnant's exact civil-from-days Gregorian conversion.
pub fn format_unix_secs_utc(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let rem = unix_secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let year = y + i64::from(m <= 2);

    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

mod opt_json_f64 {
    use serde::{Deserialize, Deserializer, Serializer, de};

    pub fn serialize<S>(value: &Option<f64>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match value {
            None => serializer.serialize_none(),
            Some(v) if v.is_finite() => serializer.serialize_f64(*v),
            Some(v) if v.is_infinite() && v.is_sign_positive() => serializer.serialize_str("inf"),
            Some(v) if v.is_infinite() => serializer.serialize_str("-inf"),
            Some(_) => serializer.serialize_str("nan"),
        }
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<f64>, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum RawOptF64 {
            Num(f64),
            Str(String),
        }

        let opt = Option::<RawOptF64>::deserialize(deserializer)?;
        match opt {
            None => Ok(None),
            Some(RawOptF64::Num(v)) => Ok(Some(v)),
            Some(RawOptF64::Str(s)) => match s.as_str() {
                "inf" | "+inf" | "Infinity" => Ok(Some(f64::INFINITY)),
                "-inf" | "-Infinity" => Ok(Some(f64::NEG_INFINITY)),
                "nan" | "NaN" => Ok(Some(f64::NAN)),
                other => other
                    .parse::<f64>()
                    .map(Some)
                    .map_err(|_| de::Error::custom(format!("invalid float '{other}'"))),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_timestamp_formatting_matches_known_dates() {
        assert_eq!(format_unix_secs_utc(0), "1970-01-01T00:00:00Z");
        // Leap day 2024-02-29T12:34:56Z = 1709210096
        assert_eq!(format_unix_secs_utc(1_709_210_096), "2024-02-29T12:34:56Z");
        // 2026-12-11T19:00:00Z (PoE 2 v1.0 launch day!) = 1797015600
        assert_eq!(format_unix_secs_utc(1_797_015_600), "2026-12-11T19:00:00Z");
    }

    #[test]
    fn parse_area_mods_handles_commas_semicolons_and_thousands() {
        let mods = parse_area_mods(&[
            "-12% maximum resistances, Monsters deal 1,000 extra damage; Less recovery".to_string(),
            "  +35% Monster Critical Strike Chance ".to_string(),
        ]);
        assert_eq!(
            mods,
            vec![
                "-12% maximum resistances",
                "Monsters deal 1,000 extra damage",
                "Less recovery",
                "+35% Monster Critical Strike Chance",
            ]
        );
    }

    #[test]
    fn validate_slug_rejects_path_traversal() {
        assert!(validate_slug("shadow-infiltrator-endgame").is_ok());
        assert!(validate_slug("").is_err());
        assert!(validate_slug("..").is_err());
        assert!(validate_slug("../evil").is_err());
        assert!(validate_slug("a/b").is_err());
    }
}
