use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::character::jsonl::{append_jsonl_record, read_jsonl_records};
use crate::config::{WorkspacePaths, utc_now_iso8601};
use crate::guardrails::{MaxHitCheck, Pass4SurvivabilityReport, ResistCheck, SurvivabilityFloors};
use crate::pob::PobSupervisor;
use crate::tree::PassiveGraph;

use super::death_eval::evaluate_live_pass4;
pub use super::death_eval::{
    DeathLogResources, PreparedDeathLog, prepare_death_log, prepare_death_log_with_resources,
    summarize_death_history_from_path,
};
use super::item_eval::opt_json_f64;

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

/// Complete a prepared death log by running live Pass 4 when needed, appending the JSONL record,
/// and summarizing death history with minimal field projection.
pub fn finish_death_log(
    paths: &WorkspacePaths,
    sup: Option<&mut PobSupervisor>,
    opts: &DeathLogOptions,
    prepared: PreparedDeathLog,
    resources: &DeathLogResources<'_>,
) -> Result<DeathLogReport> {
    let PreparedDeathLog {
        build_source,
        spec,
        slug,
        effective_milestone,
        milestone_context,
        effective_profile,
        floors,
        cached_pass4,
        needs_live_worker,
    } = prepared;

    let (pass4_opt, audit_source) = if let Some((p4, src_label)) = cached_pass4 {
        (Some(p4), src_label)
    } else if needs_live_worker {
        if let Some(supervisor) = sup {
            let p4 = evaluate_live_pass4(
                paths,
                supervisor,
                &spec,
                &milestone_context,
                &floors,
                resources,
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
        &floors,
        pass4_opt.as_ref(),
    );

    let entry = DeathLogEntry {
        schema_version: DEATH_LOG_SCHEMA_VERSION,
        timestamp_utc: utc_now_iso8601(),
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
    let history = summarize_death_history_from_path(&log_path)?;

    Ok(DeathLogReport {
        log_path: log_path.display().to_string(),
        entry,
        history,
    })
}

/// Record a death event using optional pre-loaded workspace resources.
pub fn record_death_with_resources(
    paths: &WorkspacePaths,
    sup: Option<&mut PobSupervisor>,
    opts: &DeathLogOptions,
    resources: &DeathLogResources<'_>,
) -> Result<DeathLogReport> {
    let prepared = prepare_death_log_with_resources(paths, opts, resources)?;
    finish_death_log(paths, sup, opts, prepared, resources)
}

/// Record a death event, cross-referencing cached audit Pass 4 data or an active [`PobSupervisor`],
/// appending the JSONL record to `builds/<slug>/deaths.jsonl`, and returning the structured report.
pub fn record_death_with_supervisor(
    paths: &WorkspacePaths,
    sup: Option<&mut PobSupervisor>,
    opts: &DeathLogOptions,
) -> Result<DeathLogReport> {
    record_death_with_resources(paths, sup, opts, &DeathLogResources::default())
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
    let prepared = prepare_death_log(paths, opts)?;
    if prepared.needs_live_worker() {
        let (sup_res, graph_res) = std::thread::scope(|s| {
            let sup_handle =
                s.spawn(|| PobSupervisor::new(paths.clone(), boot_timeout, request_timeout));
            let graph_res = PassiveGraph::load_from_workspace(paths);
            let sup_res = sup_handle
                .join()
                .map_err(|_| anyhow::anyhow!("PoB2 supervisor boot thread panicked"))
                .and_then(|r| r.map_err(anyhow::Error::from));
            (sup_res, graph_res)
        });
        match (sup_res, graph_res) {
            (Ok(mut sup), Ok(graph)) => {
                let resources = DeathLogResources {
                    graph: Some(&graph),
                    ..Default::default()
                };
                let res = finish_death_log(paths, Some(&mut sup), opts, prepared, &resources);
                let _ = sup.shutdown();
                return res;
            }
            (Ok(sup), Err(err)) => {
                let _ = sup.shutdown();
                return Err(err);
            }
            (Err(err), _) => return Err(err),
        }
    }

    finish_death_log(paths, None, opts, prepared, &DeathLogResources::default())
}

/// Append a single JSONL record to `log_path`, creating parent directories if needed.
pub fn append_death_entry(log_path: &Path, entry: &DeathLogEntry) -> Result<()> {
    append_jsonl_record(log_path, entry, "DeathLogEntry")
}

/// Read and parse every JSONL record from `log_path`.
pub fn read_death_entries(log_path: &Path) -> Result<Vec<DeathLogEntry>> {
    read_jsonl_records(log_path, "death log")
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
            let es_chaos_note =
                if pass4.is_some_and(|p| !p.chaos_inoculation && p.recovery.energy_shield > 0.0) {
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

    if mod_flags.recovery_pressure && !implicated.iter().any(|f| f.floor_key == "recovery") {
        implicated.push(implicate_recovery(
            FloorRelevance::Secondary,
            floors,
            pass4,
            "Area modifiers penalize regeneration/recovery, turning multi-hit sequences lethal.",
        ));
    }
    if mod_flags.resist_pressure && !implicated.iter().any(|f| f.floor_key == "elem_overcap") {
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
                &format!(
                    "{elem} Max Hit reflects effective pool buffer against heavy {elem} ticks."
                ),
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

type FloorEvalSnapshot = (Option<f64>, Option<String>, Option<bool>, Vec<String>);

fn build_implicated_floor(
    floor_key: impl Into<String>,
    layer: impl Into<String>,
    relevance: FloorRelevance,
    floor_requirement: impl Into<String>,
    floor_value: Option<f64>,
    eval: Option<FloorEvalSnapshot>,
    rationale: &str,
) -> ImplicatedFloor {
    let (current_value, current_summary, floor_passed, finding_codes) =
        eval.unwrap_or((None, None, None, Vec::new()));
    ImplicatedFloor {
        floor_key: floor_key.into(),
        layer: layer.into(),
        relevance,
        floor_requirement: floor_requirement.into(),
        floor_value,
        current_value,
        current_summary,
        floor_passed,
        finding_codes,
        rationale: rationale.to_string(),
    }
}

fn single_code_if_failed(passed: bool, code: &str) -> Vec<String> {
    if passed {
        Vec::new()
    } else {
        vec![code.to_string()]
    }
}

fn implicate_max_hit_floor(
    floor_key: &str,
    dmg_type: &str,
    floor: f64,
    fail_code: &str,
    relevance: FloorRelevance,
    pass4: Option<&Pass4SurvivabilityReport>,
    rationale: &str,
) -> ImplicatedFloor {
    let eval = pass4
        .and_then(|p4| find_max_hit(p4, dmg_type).map(|mh| (p4, mh)))
        .map(|(p4, mh)| {
            let is_ci = dmg_type.eq_ignore_ascii_case("Chaos")
                && (p4.chaos_inoculation
                    || (mh.max_hit.is_infinite() && mh.max_hit.is_sign_positive()));
            let summary = if is_ci {
                "Immune (Chaos Inoculation)".to_string()
            } else if dmg_type.eq_ignore_ascii_case("Physical") {
                format!(
                    "{:.0} ({:.2}x EnemyDamage {:.0}; Armour={:.0}, Evasion={:.0})",
                    mh.max_hit,
                    mh.max_hit_to_enemy_damage_ratio,
                    mh.enemy_damage,
                    p4.armour,
                    p4.evasion
                )
            } else {
                format!(
                    "{:.0} ({:.2}x EnemyDamage {:.0})",
                    mh.max_hit, mh.max_hit_to_enemy_damage_ratio, mh.enemy_damage
                )
            };
            let passed = is_ci || mh.max_hit + 1e-6 >= floor;
            (
                Some(mh.max_hit),
                Some(summary),
                Some(passed),
                single_code_if_failed(passed, fail_code),
            )
        });
    build_implicated_floor(
        floor_key,
        format!("{dmg_type} Max Hit"),
        relevance,
        format!(">= {floor:.0}"),
        Some(floor),
        eval,
        rationale,
    )
}

fn implicate_phys_max_hit(
    relevance: FloorRelevance,
    floors: &SurvivabilityFloors,
    pass4: Option<&Pass4SurvivabilityReport>,
    rationale: &str,
) -> ImplicatedFloor {
    implicate_max_hit_floor(
        "phys_max_hit",
        "Physical",
        floors.phys_max_hit,
        "BELOW_PHYS_MAX_HIT_FLOOR",
        relevance,
        pass4,
        rationale,
    )
}

fn implicate_elem_max_hit(
    elem: &str,
    relevance: FloorRelevance,
    floors: &SurvivabilityFloors,
    pass4: Option<&Pass4SurvivabilityReport>,
    rationale: &str,
) -> ImplicatedFloor {
    implicate_max_hit_floor(
        "elem_max_hit",
        elem,
        floors.elem_max_hit,
        "BELOW_ELEM_MAX_HIT_FLOOR",
        relevance,
        pass4,
        rationale,
    )
}

fn implicate_chaos_max_hit(
    relevance: FloorRelevance,
    floors: &SurvivabilityFloors,
    pass4: Option<&Pass4SurvivabilityReport>,
    rationale: &str,
) -> ImplicatedFloor {
    implicate_max_hit_floor(
        "chaos_max_hit",
        "Chaos",
        floors.chaos_max_hit,
        "BELOW_CHAOS_MAX_HIT_FLOOR",
        relevance,
        pass4,
        rationale,
    )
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
    let eval = pass4.and_then(|p4| find_resist(p4, elem)).map(|rc| {
        let passed = if floors.elem_capped {
            rc.capped && rc.missing_resist <= 1e-6
        } else {
            rc.resist + 1e-6 >= floors.elem_resist_min
        };
        let code = if floors.elem_capped {
            "UNCAPPED_ELEMENTAL_RESIST"
        } else {
            "BELOW_ELEMENTAL_RESIST_FLOOR"
        };
        (
            Some(rc.resist),
            Some(format!(
                "{:.0}% (cap {:.0}%, missing {:.0}%, overcap +{:.0}%)",
                rc.resist, rc.cap, rc.missing_resist, rc.overcap
            )),
            Some(passed),
            single_code_if_failed(passed, code),
        )
    });
    build_implicated_floor(
        "elem_resist",
        format!("{elem} Resistance"),
        relevance,
        req_str,
        Some(floors.elem_resist_min),
        eval,
        rationale,
    )
}

fn implicate_elem_overcap(
    elem: &str,
    relevance: FloorRelevance,
    floors: &SurvivabilityFloors,
    pass4: Option<&Pass4SurvivabilityReport>,
    rationale: &str,
) -> ImplicatedFloor {
    let eval = pass4.and_then(|p4| find_resist(p4, elem)).map(|rc| {
        let passed = rc.overcap + 1e-6 >= floors.elem_overcap_min;
        let codes = if passed || floors.elem_overcap_min <= 0.0 {
            Vec::new()
        } else {
            vec!["BELOW_ELEMENTAL_OVERCAP_FLOOR".to_string()]
        };
        (
            Some(rc.overcap),
            Some(format!(
                "+{:.0}% overcap ({:.0}% / cap {:.0}%)",
                rc.overcap, rc.resist, rc.cap
            )),
            Some(passed),
            codes,
        )
    });
    build_implicated_floor(
        "elem_overcap",
        format!("{elem} Resistance Overcap"),
        relevance,
        format!(">= +{:.0}% overcap", floors.elem_overcap_min),
        Some(floors.elem_overcap_min),
        eval,
        rationale,
    )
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
    let eval = pass4
        .and_then(|p4| find_resist(p4, "Chaos").map(|rc| (p4, rc)))
        .map(|(p4, rc)| {
            let passed = p4.chaos_inoculation
                || if floors.chaos_capped_or_ci {
                    rc.capped && rc.missing_resist <= 1e-6
                } else {
                    rc.resist + 1e-6 >= floors.chaos_resist_min
                };
            let code = if floors.chaos_capped_or_ci {
                "UNCAPPED_CHAOS_RESIST"
            } else {
                "BELOW_CHAOS_RESIST_FLOOR"
            };
            let summary = if p4.chaos_inoculation {
                "Chaos Inoculation (Chaos immune)".to_string()
            } else {
                format!(
                    "{:.0}% (cap {:.0}%, missing {:.0}%)",
                    rc.resist, rc.cap, rc.missing_resist
                )
            };
            (
                Some(rc.resist),
                Some(summary),
                Some(passed),
                single_code_if_failed(passed, code),
            )
        });
    build_implicated_floor(
        "chaos_resist",
        "Chaos Resistance",
        relevance,
        req_str,
        Some(floors.chaos_resist_min),
        eval,
        rationale,
    )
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

    let eval = pass4.map(|p4| {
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
        (
            Some(rec.recovery_pct_of_pool),
            Some(summary),
            Some(passed),
            codes,
        )
    });
    build_implicated_floor(
        "recovery",
        "Sustained Recovery",
        relevance,
        req_str,
        Some(floors.min_recovery_pct_of_pool),
        eval,
        rationale,
    )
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

    let eval = pass4.map(|p4| {
        if let Some(check) = p4
            .ailment_answers
            .iter()
            .find(|a| a.ailment.eq_ignore_ascii_case(ailment))
        {
            let code = if check.source == "missing" {
                "MISSING_AILMENT_ANSWER"
            } else {
                "UNVERIFIED_AILMENT_ANSWER"
            };
            (
                None,
                Some(format!(
                    "{} ({}: {})",
                    if check.answered {
                        "answered"
                    } else {
                        "UNANSWERED"
                    },
                    check.source,
                    check.detail
                )),
                Some(check.answered),
                single_code_if_failed(check.answered, code),
            )
        } else {
            (
                None,
                Some("not checked in current milestone required_ailments".to_string()),
                None,
                Vec::new(),
            )
        }
    });

    let mut chars = ailment.chars();
    let title_case = match chars.next() {
        Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
        None => String::new(),
    };

    build_implicated_floor(
        format!("ailment:{}", ailment.to_ascii_lowercase()),
        format!("{title_case} Answer"),
        relevance,
        req_str,
        None,
        eval,
        rationale,
    )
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
            || l.contains("penetrat")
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::format_unix_secs_utc;

    #[test]
    fn utc_timestamp_formatting_matches_known_dates() {
        assert_eq!(format_unix_secs_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_unix_secs_utc(1_709_210_096), "2024-02-29T12:34:56Z");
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
