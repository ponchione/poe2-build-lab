use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::character::jsonl::{append_jsonl_record, read_jsonl_records};
use crate::character::validate::non_empty_trimmed;
use crate::config::{WorkspacePaths, utc_now_iso8601};
use crate::guardrails::{MaxHitCheck, Pass4SurvivabilityReport, ResistCheck, SurvivabilityFloors};
use crate::pob::PobSupervisor;

use super::death_eval::evaluate_live_pass4;
pub use super::death_eval::{
    DeathLogResources, PreparedDeathLog, prepare_death_log, prepare_death_log_with_resources,
};
use super::death_summary::analyze_area_mods;
pub use super::death_summary::{parse_area_mods, summarize_death_history_from_path};
use super::death_update::next_death_entry_id;
pub use super::death_update::{
    UpdateDeathEntryPatch, record_auto_death_with_resources, record_death,
    update_death_entry_with_resources, write_death_entries_atomic,
};
use super::item_eval::baseline_source_label;
use crate::guardrails::json_f64::opt_json_f64;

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
    Shock,
    Electrocute,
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
            Self::Shock => "shock",
            Self::Electrocute => "electrocute",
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
            "shock" | "shocked" => Ok(Self::Shock),
            "electrocute" | "electrocuted" => Ok(Self::Electrocute),
            "stun" | "stunned" => Ok(Self::Stun),
            "mixed" => Ok(Self::Mixed),
            "unknown" => Ok(Self::Unknown),
            other => bail!(
                "invalid --damage-type '{other}' (expected physical, fire, cold, lightning, chaos, elemental, bleed, poison, ignite, freeze, shock, electrocute, stun, mixed, or unknown)"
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub timestamp_utc: String,
    pub build_slug: String,
    pub build_input: String,
    pub profile: String,
    pub milestone: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_level: Option<u8>,
    pub damage_type: DeathDamageType,
    pub kind: DeathDamageKind,
    pub source: String,
    #[serde(default)]
    pub area_mods: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default)]
    pub auto_logged: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screenshot_file: Option<String>,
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

impl DeathHistorySummary {
    pub(crate) fn record(
        &mut self,
        damage_type: DeathDamageType,
        kind: DeathDamageKind,
        primary_floors: impl IntoIterator<Item = String>,
    ) {
        self.total_deaths += 1;
        *self
            .by_damage_type
            .entry(damage_type.as_str().to_string())
            .or_insert(0) += 1;
        *self.by_kind.entry(kind.as_str().to_string()).or_insert(0) += 1;
        for key in primary_floors {
            *self.by_primary_floor.entry(key).or_insert(0) += 1;
        }
    }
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

/// Returns the default death-log JSONL path for `slug`: `<workspace>/builds/<slug>/deaths.jsonl`.
pub fn default_death_log_path(paths: &WorkspacePaths, slug: &str) -> Result<PathBuf> {
    Ok(paths
        .root
        .join("builds")
        .join(validate_slug(slug)?)
        .join("deaths.jsonl"))
}

/// Validate a build slug used as a directory component under `builds/`.
pub fn validate_slug(slug: &str) -> Result<String> {
    crate::character::validate_slug(slug.trim())
}

pub(crate) fn resolve_pass4(
    paths: &WorkspacePaths,
    sup: Option<&mut PobSupervisor>,
    prepared: &mut PreparedDeathLog,
    resources: &DeathLogResources<'_>,
) -> Result<(Option<Pass4SurvivabilityReport>, String)> {
    if let Some((p4, src_label)) = prepared.cached_pass4.take() {
        return Ok((Some(p4), src_label));
    }
    if prepared.needs_live_worker
        && let Some(supervisor) = sup
    {
        let p4 = evaluate_live_pass4(
            paths,
            supervisor,
            &prepared.spec,
            &prepared.milestone_context,
            &prepared.floors,
            resources,
        )?;
        return Ok((Some(p4), "live_pass4".to_string()));
    }
    Ok((None, "profile_floors_only".to_string()))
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
    finish_death_log_inner(paths, sup, opts, prepared, resources, false)
}

pub(crate) fn finish_death_log_inner(
    paths: &WorkspacePaths,
    sup: Option<&mut PobSupervisor>,
    opts: &DeathLogOptions,
    mut prepared: PreparedDeathLog,
    resources: &DeathLogResources<'_>,
    auto_logged: bool,
) -> Result<DeathLogReport> {
    let (pass4_opt, audit_source) = resolve_pass4(paths, sup, &mut prepared, resources)?;
    let area_mods = parse_area_mods(&opts.area_mods);
    let (implicated_floors, area_mod_factors, recommendation) = map_death_to_pass4_floors(
        opts.damage_type,
        opts.kind,
        &area_mods,
        &prepared.effective_profile,
        &prepared.effective_milestone,
        &prepared.floors,
        pass4_opt.as_ref(),
    );

    let baseline_source = Some(baseline_source_label(&prepared.build_source));
    let entry = DeathLogEntry {
        schema_version: DEATH_LOG_SCHEMA_VERSION,
        id: Some(next_death_entry_id()),
        timestamp_utc: utc_now_iso8601(),
        build_slug: prepared.slug.clone(),
        build_input: prepared.build_source,
        profile: prepared.effective_profile,
        milestone: prepared.effective_milestone,
        baseline_source,
        baseline_level: Some(prepared.spec.character.level),
        damage_type: opts.damage_type,
        kind: opts.kind,
        source: opts.source.trim().to_string(),
        area_mods,
        notes: non_empty_trimmed(opts.notes.as_deref()).map(ToOwned::to_owned),
        auto_logged,
        screenshot_file: None,
        implicated_floors,
        area_mod_factors,
        audit_source,
        recommendation,
    };

    let log_path = match &opts.log_file {
        Some(p) => p.clone(),
        None => default_death_log_path(paths, &prepared.slug)?,
    };

    append_jsonl_record(&log_path, &entry, "DeathLogEntry")?;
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

/// Read and parse every JSONL record from `log_path`.
pub fn read_death_entries(log_path: &Path) -> Result<Vec<DeathLogEntry>> {
    read_jsonl_records(log_path, "death log")
}

/// Aggregate logged death entries into counts by damage type, hit/dot kind, and primary floor.
pub fn summarize_death_history(entries: &[DeathLogEntry]) -> DeathHistorySummary {
    let mut summary = DeathHistorySummary::default();
    for e in entries {
        let primary = e
            .implicated_floors
            .iter()
            .filter(|f| f.relevance == FloorRelevance::Primary)
            .map(|f| f.floor_key.clone());
        summary.record(e.damage_type, e.kind, primary);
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
    use FloorRelevance::{Primary, Secondary};
    let mod_flags = analyze_area_mods(area_mods);
    let overcap_rel = if mod_flags.resist_pressure {
        Primary
    } else {
        Secondary
    };
    let mut ctx = FloorCtx {
        floors,
        pass4,
        out: Vec::new(),
    };

    match damage_type {
        DeathDamageType::Physical => {
            match kind {
                DeathDamageKind::Hit => {
                    ctx.phys(Primary, "Physical hit deaths directly test PhysicalMaximumHitTaken (Armour, PDR, Life/ES pool, block, crit mitigation).");
                    ctx.ailment("stun", Secondary, "Large physical hits can stun-lock characters without sufficient Stun Threshold or a Stone Charm.");
                }
                DeathDamageKind::Dot => {
                    ctx.recovery(Primary, "Physical DoTs bypass Armour and test sustained Life/ES recovery per second and net regen.");
                    ctx.ailment("bleed", Primary, "Physical DoT deaths in PoE 2 are commonly Bleeding — verify Staunching Charm or Bleed immunity.");
                    ctx.phys(Secondary, "Initial hit magnitude scales Bleed size; raw Life+ES pool buys reaction time.");
                }
            }
        }
        DeathDamageType::Bleed => {
            ctx.ailment("bleed", Primary, "Bleed deaths directly implicate the Pass 4 Bleed answer (Staunching Charm, BleedAvoidChance, or Chaos Inoculation).");
            ctx.recovery(Primary, "Sustained recovery per second and net regeneration counter Bleed damage over time.");
            ctx.phys(Secondary, "Physical hit mitigation reduces the initial hit that inflicts Bleed (Armour does not reduce the Bleed DoT itself).");
        }
        DeathDamageType::Fire => {
            ctx.push_elemental("Fire", kind, overcap_rel);
            if kind == DeathDamageKind::Dot {
                ctx.ailment("ignite", Secondary, "Fire DoT deaths often stem from Ignite / burning ground — check Dousing Charm or ailment duration reduction.");
            }
        }
        DeathDamageType::Ignite => {
            ctx.recovery(
                Primary,
                "Ignite damage over time tests sustained recovery rate and net regeneration.",
            );
            ctx.elem_res(
                "Fire",
                Primary,
                "Fire Resistance directly mitigates Ignite damage over time.",
            );
            ctx.ailment("ignite", Primary, "Ignite deaths implicate an ignite/burning mitigation answer (Dousing Charm, reduced ailment duration, or immunity).");
            ctx.elem_over("Fire", overcap_rel, "Fire Resistance overcap protects against Exposure / Flammability curses that spike Ignite damage.");
            ctx.elem(
                "Fire",
                Secondary,
                "Fire Max Hit / effective pool buffers against large igniting hits.",
            );
        }
        DeathDamageType::Cold => {
            ctx.push_elemental("Cold", kind, overcap_rel);
            ctx.ailment("freeze", Secondary, "Heavy Cold hits can Freeze — verify Thawing Charm, Ailment Threshold, or Freeze immunity.");
        }
        DeathDamageType::Freeze => {
            ctx.ailment("freeze", Primary, "Freeze deaths directly implicate the Pass 4 Freeze answer (Thawing Charm, FreezeAvoidChance, or Ailment Threshold).");
            ctx.elem(
                "Cold",
                Primary,
                "Cold hit mitigation reduces Freeze build-up and lethal shatter follow-ups.",
            );
            ctx.elem_res("Cold", Primary, "Uncapped Cold Resistance sharply increases incoming Cold damage and Freeze buildup.");
            ctx.elem_over(
                "Cold",
                overcap_rel,
                "Cold Resistance overcap prevents Exposure or curses from dropping you below cap.",
            );
        }
        DeathDamageType::Lightning => {
            ctx.push_elemental("Lightning", kind, overcap_rel);
            ctx.ailment("shock", Secondary, "Heavy Lightning hits can Shock (+20% or more damage taken) — check Grounding Charm or Shock avoidance.");
        }
        DeathDamageType::Shock | DeathDamageType::Electrocute => {
            let ail = if damage_type == DeathDamageType::Shock {
                "shock"
            } else {
                "electrocute"
            };
            ctx.ailment(ail, Primary, "Lightning ailment deaths directly implicate a Shock/Electrocute mitigation answer (Grounding Charm, ShockAvoidChance, or Ailment Threshold).");
            ctx.push_elemental("Lightning", kind, overcap_rel);
        }
        DeathDamageType::Elemental => {
            ctx.push_elemental(worst_elemental_type(pass4), kind, overcap_rel);
        }
        DeathDamageType::Chaos => {
            let es_note =
                if pass4.is_some_and(|p| !p.chaos_inoculation && p.recovery.energy_shield > 0.0) {
                    " Note: in PoE 2 v1.0 Energy Shield takes 2x Chaos damage (0% bypass)."
                } else {
                    ""
                };
            match kind {
                DeathDamageKind::Hit => {
                    ctx.chaos(
                        Primary,
                        &format!("Chaos hit deaths directly test ChaosMaximumHitTaken.{es_note}"),
                    );
                    ctx.chaos_res(Primary, &format!("Chaos Resistance cap (or Chaos Inoculation) is the main lever against Chaos bursts.{es_note}"));
                }
                DeathDamageKind::Dot => {
                    ctx.recovery(
                        Primary,
                        "Chaos DoT deaths test sustained recovery rate and net regeneration.",
                    );
                    ctx.chaos_res(Primary, &format!("Chaos Resistance (or Chaos Inoculation) directly mitigates Chaos DoTs.{es_note}"));
                    ctx.ailment("poison", Primary, "Chaos DoT deaths often involve stacking Poison — verify Antidote Charm, Poison avoidance, or CI.");
                    ctx.chaos(
                        Secondary,
                        &format!("Chaos Max Hit reflects effective pool vs Chaos damage.{es_note}"),
                    );
                }
            }
        }
        DeathDamageType::Poison => {
            ctx.ailment("poison", Primary, "Poison deaths directly implicate the Pass 4 Poison answer (Antidote Charm, PoisonAvoidChance, or Chaos Inoculation).");
            ctx.recovery(
                Primary,
                "Sustained recovery per second counters stacking Poison DoTs.",
            );
            ctx.chaos_res(Primary, "Chaos Resistance mitigates Poison damage (and Chaos Inoculation grants full immunity).");
            ctx.chaos(
                Secondary,
                "Chaos Max Hit indicates total Chaos pool margin.",
            );
        }
        DeathDamageType::Stun => {
            ctx.ailment("stun", Primary, "Stun deaths directly implicate the Pass 4 Stun answer (Stone Charm, Stun Threshold, or StunAvoidChance).");
            ctx.phys(
                Primary,
                "Large hits drive stun build-up and follow-up damage while stunned.",
            );
        }
        DeathDamageType::Mixed | DeathDamageType::Unknown => {
            let hit_rel = if kind == DeathDamageKind::Hit {
                Primary
            } else {
                Secondary
            };
            if kind == DeathDamageKind::Dot {
                ctx.recovery(Primary, "Mixed/unknown DoT deaths point primarily to sustained recovery rate and net regeneration.");
            }
            ctx.phys(
                hit_rel,
                "Check Physical Max Hit when damage source is mixed or unknown.",
            );
            ctx.elem(
                worst_elemental_type(pass4),
                hit_rel,
                "Check lowest Elemental Max Hit when damage source is mixed or unknown.",
            );
            ctx.chaos(
                Secondary,
                "Check Chaos Max Hit when damage source is mixed or unknown.",
            );
        }
    }

    if mod_flags.recovery_pressure && !ctx.has_key("recovery") {
        ctx.recovery(
            Secondary,
            "Area modifiers penalize regeneration/recovery, turning multi-hit sequences lethal.",
        );
    }
    if mod_flags.resist_pressure && !ctx.has_key("elem_overcap") {
        ctx.elem_over(
            worst_elemental_type(pass4),
            Secondary,
            "Area modifiers reduce/penetrate resistances — elemental overcap is critical.",
        );
    }

    let recommendation = build_recommendation(
        damage_type,
        kind,
        profile_name,
        milestone_name,
        &ctx.out,
        &mod_flags.factors,
    );
    (ctx.out, mod_flags.factors, recommendation)
}

type FloorEvalSnapshot = (Option<f64>, Option<String>, Option<bool>, Vec<String>);

struct FloorCtx<'a> {
    floors: &'a SurvivabilityFloors,
    pass4: Option<&'a Pass4SurvivabilityReport>,
    out: Vec<ImplicatedFloor>,
}

impl FloorCtx<'_> {
    fn has_key(&self, key: &str) -> bool {
        self.out.iter().any(|f| f.floor_key == key)
    }

    fn push_floor(
        &mut self,
        floor_key: impl Into<String>,
        layer: impl Into<String>,
        relevance: FloorRelevance,
        req: (impl Into<String>, Option<f64>),
        eval: Option<FloorEvalSnapshot>,
        rationale: &str,
    ) {
        let (current_value, current_summary, floor_passed, finding_codes) =
            eval.unwrap_or((None, None, None, Vec::new()));
        self.out.push(ImplicatedFloor {
            floor_key: floor_key.into(),
            layer: layer.into(),
            relevance,
            floor_requirement: req.0.into(),
            floor_value: req.1,
            current_value,
            current_summary,
            floor_passed,
            finding_codes,
            rationale: rationale.to_string(),
        });
    }

    fn max_hit(
        &mut self,
        floor_key: &str,
        dmg_type: &str,
        floor: f64,
        fail_code: &str,
        rel: FloorRelevance,
        rat: &str,
    ) {
        let eval = self
            .pass4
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
        self.push_floor(
            floor_key,
            format!("{dmg_type} Max Hit"),
            rel,
            (format!(">= {floor:.0}"), Some(floor)),
            eval,
            rat,
        );
    }

    fn phys(&mut self, rel: FloorRelevance, rat: &str) {
        self.max_hit(
            "phys_max_hit",
            "Physical",
            self.floors.phys_max_hit,
            "BELOW_PHYS_MAX_HIT_FLOOR",
            rel,
            rat,
        );
    }

    fn elem(&mut self, elem: &str, rel: FloorRelevance, rat: &str) {
        self.max_hit(
            "elem_max_hit",
            elem,
            self.floors.elem_max_hit,
            "BELOW_ELEM_MAX_HIT_FLOOR",
            rel,
            rat,
        );
    }

    fn chaos(&mut self, rel: FloorRelevance, rat: &str) {
        self.max_hit(
            "chaos_max_hit",
            "Chaos",
            self.floors.chaos_max_hit,
            "BELOW_CHAOS_MAX_HIT_FLOOR",
            rel,
            rat,
        );
    }

    fn push_elemental(&mut self, elem: &str, kind: DeathDamageKind, overcap_rel: FloorRelevance) {
        use FloorRelevance::{Primary, Secondary};
        match kind {
            DeathDamageKind::Hit => {
                self.elem(elem, Primary, &format!("{elem} hit deaths directly test {elem}MaximumHitTaken against the Pass 4 elemental max-hit floor."));
                self.elem_res(
                    elem,
                    Primary,
                    &format!("Uncapped {elem} Resistance multiplies incoming {elem} hit damage."),
                );
                self.elem_over(elem, overcap_rel, &format!("{elem} Resistance overcap buffers against Exposure, Elemental Weakness curses, and resist-shred effects."));
            }
            DeathDamageKind::Dot => {
                self.recovery(Primary, &format!("{elem} DoT deaths test sustained recovery rate and net regeneration against ongoing damage."));
                self.elem_res(
                    elem,
                    Primary,
                    &format!("{elem} Resistance directly mitigates {elem} damage over time."),
                );
                self.elem_over(elem, overcap_rel, &format!("{elem} Resistance overcap protects DoT mitigation under Exposure or curses."));
                self.elem(
                    elem,
                    Secondary,
                    &format!(
                        "{elem} Max Hit reflects effective pool buffer against heavy {elem} ticks."
                    ),
                );
            }
        }
    }

    fn elem_res(&mut self, elem: &str, rel: FloorRelevance, rat: &str) {
        let req = if self.floors.elem_capped {
            format!("capped (Missing{elem}Resist == 0)")
        } else {
            format!(">= {:.0}%", self.floors.elem_resist_min)
        };
        let eval = self.pass4.and_then(|p4| find_resist(p4, elem)).map(|rc| {
            let passed = if self.floors.elem_capped {
                rc.capped && rc.missing_resist <= 1e-6
            } else {
                rc.resist + 1e-6 >= self.floors.elem_resist_min
            };
            let code = if self.floors.elem_capped {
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
        self.push_floor(
            "elem_resist",
            format!("{elem} Resistance"),
            rel,
            (req, Some(self.floors.elem_resist_min)),
            eval,
            rat,
        );
    }

    fn elem_over(&mut self, elem: &str, rel: FloorRelevance, rat: &str) {
        let min = self.floors.elem_overcap_min;
        let eval = self.pass4.and_then(|p4| find_resist(p4, elem)).map(|rc| {
            let passed = rc.overcap + 1e-6 >= min;
            let codes =
                single_code_if_failed(passed || min <= 0.0, "BELOW_ELEMENTAL_OVERCAP_FLOOR");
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
        self.push_floor(
            "elem_overcap",
            format!("{elem} Resistance Overcap"),
            rel,
            (format!(">= +{min:.0}% overcap"), Some(min)),
            eval,
            rat,
        );
    }

    fn chaos_res(&mut self, rel: FloorRelevance, rat: &str) {
        let req = if self.floors.chaos_capped_or_ci {
            "capped (MissingChaosResist == 0) or Chaos Inoculation".to_string()
        } else {
            format!(
                ">= {:.0}% (or Chaos Inoculation)",
                self.floors.chaos_resist_min
            )
        };
        let eval = self
            .pass4
            .and_then(|p4| find_resist(p4, "Chaos").map(|rc| (p4, rc)))
            .map(|(p4, rc)| {
                let passed = p4.chaos_inoculation
                    || if self.floors.chaos_capped_or_ci {
                        rc.capped && rc.missing_resist <= 1e-6
                    } else {
                        rc.resist + 1e-6 >= self.floors.chaos_resist_min
                    };
                let code = if self.floors.chaos_capped_or_ci {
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
        self.push_floor(
            "chaos_resist",
            "Chaos Resistance",
            rel,
            (req, Some(self.floors.chaos_resist_min)),
            eval,
            rat,
        );
    }

    fn recovery(&mut self, rel: FloorRelevance, rat: &str) {
        let floors = self.floors;
        let req = if floors.min_recovery_pct_of_pool > 0.0 {
            format!(
                ">= {:.1}% of pool/s (net regen >= 0, recovery plan required)",
                floors.min_recovery_pct_of_pool
            )
        } else if floors.require_net_positive_regen || floors.require_recovery_plan {
            "net positive regen + active recovery plan".to_string()
        } else {
            "no hard milestone recovery floor".to_string()
        };
        let eval = self.pass4.map(|p4| {
            let rec = &p4.recovery;
            let mut codes = Vec::new();
            if floors.require_net_positive_regen
                && (rec.net_regen < -1e-6
                    || (!p4.chaos_inoculation && rec.life_regen_recovery < -1e-6)
                    || (rec.energy_shield > 0.0 && rec.es_regen_recovery < -1e-6))
            {
                codes.push("NEGATIVE_NET_REGEN".to_string());
            }
            let no_flask = p4.chaos_inoculation || rec.life_flask_recovery <= 1e-6;
            if floors.require_recovery_plan && rec.total_recovery_per_sec <= 1e-6 && no_flask {
                codes.push("MISSING_RECOVERY_PLAN".to_string());
            }
            if floors.min_recovery_pct_of_pool > 0.0
                && rec.recovery_pct_of_pool + 1e-6 < floors.min_recovery_pct_of_pool
            {
                codes.push("BELOW_RECOVERY_FLOOR".to_string());
            }
            let summary = format!(
                "{:.1}%/s ({:.1}/s of {:.0} pool: regen={:.1}, leech={:.1}, es_recharge={:.1}, life_recharge={:.1}, flask={:.1})",
                rec.recovery_pct_of_pool,
                rec.total_recovery_per_sec,
                rec.primary_pool,
                rec.net_regen,
                rec.life_leech_rate + rec.es_leech_rate,
                rec.es_recharge,
                rec.life_recharge,
                rec.life_flask_recovery
            );
            (
                Some(rec.recovery_pct_of_pool),
                Some(summary),
                Some(codes.is_empty()),
                codes,
            )
        });
        self.push_floor(
            "recovery",
            "Sustained Recovery",
            rel,
            (req, Some(floors.min_recovery_pct_of_pool)),
            eval,
            rat,
        );
    }

    fn ailment(&mut self, ailment: &str, rel: FloorRelevance, rat: &str) {
        let required = self
            .floors
            .required_ailments
            .iter()
            .any(|a| a.eq_ignore_ascii_case(ailment));
        let req = if required {
            format!("verified '{ailment}' answer required by Pass 4 profile")
        } else {
            format!("'{ailment}' answer optional at this milestone (recommended after death)")
        };
        let eval = self.pass4.map(|p4| {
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
                let state = if check.answered {
                    "answered"
                } else {
                    "UNANSWERED"
                };
                (
                    None,
                    Some(format!("{state} ({}: {})", check.source, check.detail)),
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
        self.push_floor(
            format!("ailment:{}", ailment.to_ascii_lowercase()),
            format!("{title_case} Answer"),
            rel,
            (req, None),
            eval,
            rat,
        );
    }
}

fn worst_elemental_type(pass4: Option<&Pass4SurvivabilityReport>) -> &'static str {
    let Some(p4) = pass4 else {
        return "Fire";
    };
    ["Fire", "Cold", "Lightning"]
        .into_iter()
        .filter_map(|e| find_max_hit(p4, e).map(|mh| (e, mh.max_hit)))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map_or("Fire", |(e, _)| e)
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

fn single_code_if_failed(passed: bool, code: &str) -> Vec<String> {
    if passed {
        Vec::new()
    } else {
        vec![code.to_string()]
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
    let primary = |passed: Option<bool>| {
        implicated
            .iter()
            .filter(move |f| f.relevance == FloorRelevance::Primary && f.floor_passed == passed)
    };
    let failing: Vec<String> = primary(Some(false))
        .map(|f| format!("{} ({})", f.layer, f.floor_key))
        .collect();
    if !failing.is_empty() {
        return format!(
            "Build currently FAILS implicated Pass 4 floor(s) for {profile_name}/{milestone_name}: {}. Upgrade these layers before raising profile thresholds.",
            failing.join(", ")
        );
    }

    let passing: Vec<&str> = primary(Some(true)).map(|f| f.floor_key.as_str()).collect();
    if !passing.is_empty() {
        if !area_mod_factors.is_empty() {
            return format!(
                "Build PASSED provisional Pass 4 floor(s) ({}) for {profile_name}/{milestone_name}, but lethal area modifiers were active ({}). Re-roll overlapping damage/penetration mods or raise floor margin in profiles/guardrails.toml.",
                passing.join(", "),
                area_mod_factors.join("; ")
            );
        }
        return format!(
            "Build PASSED provisional Pass 4 floor(s) ({}) for {profile_name}/{milestone_name} yet died to {} {}. If this recurs in normal content, raise the provisional floor in profiles/guardrails.toml (or switch to the 'relaxed' profile).",
            passing.join(", "),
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
