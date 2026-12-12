use std::collections::BTreeSet;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, buildspec_to_xml};
use crate::copilot::MetricDelta;
use crate::guardrails::{MilestonesFile, OutputKeyRegistry, primary_skill_group_for_ws};
use crate::pob::{DeltaOverride, DeltaResult, PartialModLine, PobSupervisor};

/// Broad category for a sensitivity probe modifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeCategory {
    Offence,
    Defence,
    Resource,
}

/// Primary sort order for [`SensitivityReport::probes`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SensitivitySortBy {
    /// Combined relative impact: `max(0, dps_gain_pct) + max(0, ehp_gain_pct)` (default).
    #[default]
    Combined,
    /// Sort purely by primary DPS percentage gain descending.
    Offence,
    /// Sort purely by `TotalEHP` percentage gain descending.
    Defence,
}

/// A single fixed probe modifier tested via Tier A `repSlotName`/`repItem` delta (§6.10).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SensitivityProbe {
    pub id: String,
    pub label: String,
    pub category: ProbeCategory,
    /// Exact PoE 2 v1.0 mod line verified against `vendor/PathOfBuilding-PoE2/src/Modules/ModParser.lua`.
    pub mod_line: String,
    /// Numeric probe step (e.g. `100.0` for `+100 to Armour`, `1.0` for `+1 to Level of all Skills`)
    /// used to compute per-unit stat weights.
    pub unit_magnitude: f64,
}

/// Returns the default PoE 2 v1.0 sensitivity probe set covering offensive, defensive, and
/// resource gear affixes (`+100 Armour`, `+100 Life`, `+1 Skill Level`, `+20% Crit`,
/// `+15% Ailment Magnitude`, and core PoE 2 1.0 scaling axes).
pub fn default_sensitivity_probes() -> Vec<SensitivityProbe> {
    vec![
        // Defence probes
        SensitivityProbe {
            id: "life_100".to_string(),
            label: "+100 Life".to_string(),
            category: ProbeCategory::Defence,
            mod_line: "+100 to maximum Life".to_string(),
            unit_magnitude: 100.0,
        },
        SensitivityProbe {
            id: "es_50".to_string(),
            label: "+50 Energy Shield".to_string(),
            category: ProbeCategory::Defence,
            mod_line: "+50 to maximum Energy Shield".to_string(),
            unit_magnitude: 50.0,
        },
        SensitivityProbe {
            id: "armour_100".to_string(),
            label: "+100 Armour".to_string(),
            category: ProbeCategory::Defence,
            mod_line: "+100 to Armour".to_string(),
            unit_magnitude: 100.0,
        },
        SensitivityProbe {
            id: "evasion_100".to_string(),
            label: "+100 Evasion".to_string(),
            category: ProbeCategory::Defence,
            mod_line: "+100 to Evasion Rating".to_string(),
            unit_magnitude: 100.0,
        },
        SensitivityProbe {
            id: "all_elem_res_10".to_string(),
            label: "+10% All Elemental Resistances".to_string(),
            category: ProbeCategory::Defence,
            mod_line: "+10% to all Elemental Resistances".to_string(),
            unit_magnitude: 10.0,
        },
        SensitivityProbe {
            id: "chaos_res_10".to_string(),
            label: "+10% Chaos Resistance".to_string(),
            category: ProbeCategory::Defence,
            mod_line: "+10% to Chaos Resistance".to_string(),
            unit_magnitude: 10.0,
        },
        // Offence probes
        SensitivityProbe {
            id: "skill_level_1".to_string(),
            label: "+1 Skill Level".to_string(),
            category: ProbeCategory::Offence,
            mod_line: "+1 to Level of all Skills".to_string(),
            unit_magnitude: 1.0,
        },
        SensitivityProbe {
            id: "crit_chance_20".to_string(),
            label: "+20% Critical Hit Chance".to_string(),
            category: ProbeCategory::Offence,
            mod_line: "20% increased Critical Hit Chance".to_string(),
            unit_magnitude: 20.0,
        },
        SensitivityProbe {
            id: "crit_damage_20".to_string(),
            label: "+20% Critical Damage Bonus".to_string(),
            category: ProbeCategory::Offence,
            mod_line: "20% increased Critical Damage Bonus".to_string(),
            unit_magnitude: 20.0,
        },
        SensitivityProbe {
            id: "ailment_magnitude_15".to_string(),
            label: "+15% Ailment Magnitude".to_string(),
            category: ProbeCategory::Offence,
            mod_line: "15% increased Magnitude of Ailments you inflict".to_string(),
            unit_magnitude: 15.0,
        },
        SensitivityProbe {
            id: "spell_damage_20".to_string(),
            label: "+20% Spell Damage".to_string(),
            category: ProbeCategory::Offence,
            mod_line: "20% increased Spell Damage".to_string(),
            unit_magnitude: 20.0,
        },
        SensitivityProbe {
            id: "attack_damage_20".to_string(),
            label: "+20% Attack Damage".to_string(),
            category: ProbeCategory::Offence,
            mod_line: "20% increased Attack Damage".to_string(),
            unit_magnitude: 20.0,
        },
        SensitivityProbe {
            id: "elemental_damage_20".to_string(),
            label: "+20% Elemental Damage".to_string(),
            category: ProbeCategory::Offence,
            mod_line: "20% increased Elemental Damage".to_string(),
            unit_magnitude: 20.0,
        },
        SensitivityProbe {
            id: "physical_damage_20".to_string(),
            label: "+20% Global Physical Damage".to_string(),
            category: ProbeCategory::Offence,
            mod_line: "20% increased Global Physical Damage".to_string(),
            unit_magnitude: 20.0,
        },
        SensitivityProbe {
            id: "cast_speed_10".to_string(),
            label: "+10% Cast Speed".to_string(),
            category: ProbeCategory::Offence,
            mod_line: "10% increased Cast Speed".to_string(),
            unit_magnitude: 10.0,
        },
        SensitivityProbe {
            id: "attack_speed_10".to_string(),
            label: "+10% Attack Speed".to_string(),
            category: ProbeCategory::Offence,
            mod_line: "10% increased Attack Speed".to_string(),
            unit_magnitude: 10.0,
        },
        SensitivityProbe {
            id: "flat_phys_attacks_15".to_string(),
            label: "+10-20 Flat Physical Damage to Attacks".to_string(),
            category: ProbeCategory::Offence,
            mod_line: "Adds 10 to 20 Physical Damage to Attacks".to_string(),
            unit_magnitude: 15.0,
        },
        // Resource / attribute probes
        SensitivityProbe {
            id: "spirit_30".to_string(),
            label: "+30 Spirit".to_string(),
            category: ProbeCategory::Resource,
            mod_line: "+30 to Spirit".to_string(),
            unit_magnitude: 30.0,
        },
        SensitivityProbe {
            id: "mana_100".to_string(),
            label: "+100 Mana".to_string(),
            category: ProbeCategory::Resource,
            mod_line: "+100 to maximum Mana".to_string(),
            unit_magnitude: 100.0,
        },
        SensitivityProbe {
            id: "all_attributes_20".to_string(),
            label: "+20 All Attributes".to_string(),
            category: ProbeCategory::Resource,
            mod_line: "+20 to all Attributes".to_string(),
            unit_magnitude: 20.0,
        },
    ]
}

/// Options controlling [`run_sensitivity_report`].
#[derive(Debug, Clone)]
pub struct SensitivityOptions {
    /// Override milestone (`act1`, `act3`, `act6`, `early-maps`, `endgame`).
    pub milestone: Option<String>,
    /// Weapon set (`1..=3`) to evaluate against (defaults to `spec.character.weapon_set`).
    pub weapon_set: Option<u8>,
    /// 1-based main socket group (defaults to primary combat group for the chosen weapon set).
    pub main_socket_group: Option<usize>,
    /// Use build-wide `FullDPS` as the primary DPS axis when the spec has `full_dps` groups
    /// (default: `true`; falls back to `CombinedDPS` otherwise).
    pub use_full_dps: bool,
    /// Sort order for `SensitivityReport::probes` (default: `Combined`).
    pub sort_by: SensitivitySortBy,
    /// Optional custom probe list (`None` uses [`default_sensitivity_probes`]).
    pub probes: Option<Vec<SensitivityProbe>>,
}

impl Default for SensitivityOptions {
    fn default() -> Self {
        Self {
            milestone: None,
            weapon_set: None,
            main_socket_group: None,
            use_full_dps: true,
            sort_by: SensitivitySortBy::Combined,
            probes: None,
        }
    }
}

/// Evaluated result for a single sensitivity probe.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProbeSensitivityResult {
    pub rank: usize,
    pub probe_id: String,
    pub label: String,
    pub category: ProbeCategory,
    pub mod_line: String,
    pub unit_magnitude: f64,
    pub probe_parsed_cleanly: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub probe_unparsed_lines: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub probe_partial_lines: Vec<PartialModLine>,
    pub full_dps: MetricDelta,
    pub combined_dps: MetricDelta,
    pub total_dps: MetricDelta,
    pub total_dot_dps: MetricDelta,
    pub total_ehp: MetricDelta,
    pub life: MetricDelta,
    pub energy_shield: MetricDelta,
    pub armour: MetricDelta,
    pub evasion: MetricDelta,
    pub phys_max_hit: MetricDelta,
    pub fire_max_hit: MetricDelta,
    pub cold_max_hit: MetricDelta,
    pub lightning_max_hit: MetricDelta,
    pub chaos_max_hit: MetricDelta,
    pub spirit: MetricDelta,
    pub mana: MetricDelta,
    /// Relative primary DPS change (%) produced by the probe.
    pub dps_gain_pct: f64,
    /// Relative `TotalEHP` change (%) produced by the probe.
    pub ehp_gain_pct: f64,
    /// Relative `PhysicalMaximumHitTaken` change (%) produced by the probe.
    pub phys_max_hit_gain_pct: f64,
    /// Primary DPS gain divided by `unit_magnitude`.
    pub dps_per_unit: f64,
    /// `TotalEHP` gain divided by `unit_magnitude`.
    pub ehp_per_unit: f64,
    /// Combined relative gear priority weight (`max(0, dps_gain_pct) + max(0, ehp_gain_pct)`).
    pub composite_weight: f64,
}

/// Concise ranked gear stat weight summary entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RankedStatWeight {
    pub rank: usize,
    pub probe_id: String,
    pub label: String,
    pub mod_line: String,
    pub gain_pct: f64,
    pub per_unit: f64,
}

/// Complete affix sensitivity report returned by [`run_sensitivity_report`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SensitivityReport {
    pub milestone: String,
    pub weapon_set: u8,
    pub main_socket_group: usize,
    pub use_full_dps: bool,
    pub carrier_slot: String,
    pub carrier_was_empty: bool,
    pub sort_by: SensitivitySortBy,
    pub baseline_full_dps: f64,
    pub baseline_combined_dps: f64,
    pub baseline_total_ehp: f64,
    pub baseline_phys_max_hit: f64,
    pub all_probes_parsed_cleanly: bool,
    pub probes: Vec<ProbeSensitivityResult>,
    pub top_offence_weights: Vec<RankedStatWeight>,
    pub top_defence_weights: Vec<RankedStatWeight>,
}

/// Evaluates fixed probe modifiers against `spec` via a single ordered Tier A `delta` batch
/// (`repSlotName`/`repItem` on a global Belt/Jewelry carrier slot) to produce deterministic,
/// ranked gear stat weights (§6.10).
#[allow(clippy::too_many_arguments)]
pub fn run_sensitivity_report(
    sup: &mut PobSupervisor,
    keys: &OutputKeyRegistry,
    milestones: &MilestonesFile,
    spec: &BuildSpec,
    opts: &SensitivityOptions,
) -> Result<SensitivityReport> {
    let probes = opts
        .probes
        .clone()
        .unwrap_or_else(default_sensitivity_probes);
    if probes.is_empty() {
        bail!("sensitivity report requires at least one probe");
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

    let weapon_set = opts
        .weapon_set
        .unwrap_or_else(|| spec.character.weapon_set.clamp(1, 3));
    let main_socket_group = opts
        .main_socket_group
        .unwrap_or_else(|| primary_skill_group_for_ws(spec, weapon_set));
    let has_full_dps_groups = spec.skills.iter().any(|g| g.enabled && g.full_dps);
    let use_full_dps = opts.use_full_dps && has_full_dps_groups;

    // Load build via Tier C.
    let xml = buildspec_to_xml(spec, &milestone_ctx)
        .context("failed to render BuildSpec XML for sensitivity report")?;
    sup.load_xml(&xml)
        .context("failed to load BuildSpec into PoB2 worker for sensitivity report")?;

    // Choose a global (non-local-defence) Belt/Jewelry carrier slot so flat Armour/Evasion/ES
    // and all offensive/resource probes apply globally without local armour/quality scaling.
    let carrier = select_probe_carrier(spec);

    // Build ONE ordered Tier A `delta` batch:
    // index 0 = exact baseline on the carrier (without any probe line),
    // index 1..=N = carrier + each probe's single mod line.
    let mut overrides: Vec<DeltaOverride> = Vec::with_capacity(probes.len() + 1);
    overrides.push(DeltaOverride {
        rep_slot_name: Some(carrier.slot.clone()),
        rep_item_raw: Some(carrier.base_raw.clone()),
        weapon_set: Some(weapon_set),
        main_socket_group: Some(main_socket_group),
        use_full_dps: Some(use_full_dps),
        skip_ehp: Some(false),
        ..Default::default()
    });

    for probe in &probes {
        let probed_raw = append_probe_mod_to_item_raw(&carrier.base_raw, &probe.mod_line);
        overrides.push(DeltaOverride {
            rep_slot_name: Some(carrier.slot.clone()),
            rep_item_raw: Some(probed_raw),
            weapon_set: Some(weapon_set),
            main_socket_group: Some(main_socket_group),
            use_full_dps: Some(use_full_dps),
            skip_ehp: Some(false),
            ..Default::default()
        });
    }

    let results = sup
        .delta(&overrides)
        .context("PoB2 Tier A delta batch failed during sensitivity report")?;
    if results.len() != overrides.len() {
        bail!(
            "PoB2 worker returned {} results for {} sensitivity overrides",
            results.len(),
            overrides.len()
        );
    }

    let base_res = &results[0];
    let base_snap = SensitivityMetrics::from_delta(keys, base_res)?;

    // Record any pre-existing unparsed/partial lines on the carrier item itself so we isolate
    // whether each probe's injected mod line parsed cleanly.
    let base_unparsed: BTreeSet<String> = base_res
        .rep_item_coverage
        .as_ref()
        .map(|c| c.unparsed_lines.iter().cloned().collect())
        .unwrap_or_default();
    let base_partial: BTreeSet<String> = base_res
        .rep_item_coverage
        .as_ref()
        .map(|c| c.partial_lines.iter().map(|p| p.line.clone()).collect())
        .unwrap_or_default();

    let mut evaluated: Vec<ProbeSensitivityResult> = Vec::with_capacity(probes.len());
    for (probe, res) in probes.into_iter().zip(results[1..].iter()) {
        let cand_snap = SensitivityMetrics::from_delta(keys, res)?;

        let probe_unparsed_lines: Vec<String> = res
            .rep_item_coverage
            .as_ref()
            .map(|c| {
                c.unparsed_lines
                    .iter()
                    .filter(|l| !base_unparsed.contains(*l))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let probe_partial_lines: Vec<PartialModLine> = res
            .rep_item_coverage
            .as_ref()
            .map(|c| {
                c.partial_lines
                    .iter()
                    .filter(|p| !base_partial.contains(&p.line))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let probe_parsed_cleanly =
            probe_unparsed_lines.is_empty() && probe_partial_lines.is_empty();

        let full_dps = MetricDelta::compute(base_snap.full_dps, cand_snap.full_dps);
        let combined_dps = MetricDelta::compute(base_snap.combined_dps, cand_snap.combined_dps);
        let total_dps = MetricDelta::compute(base_snap.total_dps, cand_snap.total_dps);
        let total_dot_dps = MetricDelta::compute(base_snap.total_dot_dps, cand_snap.total_dot_dps);

        let total_ehp = MetricDelta::compute(base_snap.total_ehp, cand_snap.total_ehp);
        let life = MetricDelta::compute(base_snap.life, cand_snap.life);
        let energy_shield =
            MetricDelta::compute(base_snap.energy_shield, cand_snap.energy_shield);
        let armour = MetricDelta::compute(base_snap.armour, cand_snap.armour);
        let evasion = MetricDelta::compute(base_snap.evasion, cand_snap.evasion);

        let phys_max_hit = MetricDelta::compute(base_snap.phys_max_hit, cand_snap.phys_max_hit);
        let fire_max_hit = MetricDelta::compute(base_snap.fire_max_hit, cand_snap.fire_max_hit);
        let cold_max_hit = MetricDelta::compute(base_snap.cold_max_hit, cand_snap.cold_max_hit);
        let lightning_max_hit =
            MetricDelta::compute(base_snap.lightning_max_hit, cand_snap.lightning_max_hit);
        let chaos_max_hit = MetricDelta::compute(base_snap.chaos_max_hit, cand_snap.chaos_max_hit);

        let spirit = MetricDelta::compute(base_snap.spirit, cand_snap.spirit);
        let mana = MetricDelta::compute(base_snap.mana, cand_snap.mana);

        let primary_dps = if use_full_dps && full_dps.base.abs() > 1e-9 {
            &full_dps
        } else {
            &combined_dps
        };

        let dps_gain_pct = primary_dps.pct.unwrap_or(0.0);
        let ehp_gain_pct = total_ehp.pct.unwrap_or(0.0);
        let phys_max_hit_gain_pct = phys_max_hit.pct.unwrap_or(0.0);

        let denom = if probe.unit_magnitude.abs() > 1e-9 {
            probe.unit_magnitude
        } else {
            1.0
        };
        let dps_per_unit = finite_or_zero(primary_dps.delta / denom);
        let ehp_per_unit = finite_or_zero(total_ehp.delta / denom);
        let composite_weight = dps_gain_pct.max(0.0) + ehp_gain_pct.max(0.0);

        evaluated.push(ProbeSensitivityResult {
            rank: 0,
            probe_id: probe.id,
            label: probe.label,
            category: probe.category,
            mod_line: probe.mod_line,
            unit_magnitude: probe.unit_magnitude,
            probe_parsed_cleanly,
            probe_unparsed_lines,
            probe_partial_lines,
            full_dps,
            combined_dps,
            total_dps,
            total_dot_dps,
            total_ehp,
            life,
            energy_shield,
            armour,
            evasion,
            phys_max_hit,
            fire_max_hit,
            cold_max_hit,
            lightning_max_hit,
            chaos_max_hit,
            spirit,
            mana,
            dps_gain_pct: round_metric(dps_gain_pct),
            ehp_gain_pct: round_metric(ehp_gain_pct),
            phys_max_hit_gain_pct: round_metric(phys_max_hit_gain_pct),
            dps_per_unit: round_metric(dps_per_unit),
            ehp_per_unit: round_metric(ehp_per_unit),
            composite_weight: round_metric(composite_weight),
        });
    }

    let all_probes_parsed_cleanly = evaluated.iter().all(|p| p.probe_parsed_cleanly);

    // Build top offence & defence ranked weight summaries deterministically.
    let mut offence_candidates: Vec<&ProbeSensitivityResult> = evaluated
        .iter()
        .filter(|p| p.dps_gain_pct > 1e-6)
        .collect();
    offence_candidates.sort_by(|a, b| {
        b.dps_gain_pct
            .total_cmp(&a.dps_gain_pct)
            .then_with(|| a.probe_id.cmp(&b.probe_id))
    });
    let top_offence_weights: Vec<RankedStatWeight> = offence_candidates
        .into_iter()
        .enumerate()
        .map(|(i, p)| RankedStatWeight {
            rank: i + 1,
            probe_id: p.probe_id.clone(),
            label: p.label.clone(),
            mod_line: p.mod_line.clone(),
            gain_pct: p.dps_gain_pct,
            per_unit: p.dps_per_unit,
        })
        .collect();

    let mut defence_candidates: Vec<&ProbeSensitivityResult> = evaluated
        .iter()
        .filter(|p| p.ehp_gain_pct > 1e-6 || p.phys_max_hit_gain_pct > 1e-6)
        .collect();
    defence_candidates.sort_by(|a, b| {
        b.ehp_gain_pct
            .total_cmp(&a.ehp_gain_pct)
            .then_with(|| b.phys_max_hit_gain_pct.total_cmp(&a.phys_max_hit_gain_pct))
            .then_with(|| a.probe_id.cmp(&b.probe_id))
    });
    let top_defence_weights: Vec<RankedStatWeight> = defence_candidates
        .into_iter()
        .enumerate()
        .map(|(i, p)| RankedStatWeight {
            rank: i + 1,
            probe_id: p.probe_id.clone(),
            label: p.label.clone(),
            mod_line: p.mod_line.clone(),
            gain_pct: p.ehp_gain_pct,
            per_unit: p.ehp_per_unit,
        })
        .collect();

    // Sort main probes list according to `opts.sort_by`, with deterministic tie-breaking on `probe_id`.
    evaluated.sort_by(|a, b| {
        let primary = match opts.sort_by {
            SensitivitySortBy::Combined => b.composite_weight.total_cmp(&a.composite_weight),
            SensitivitySortBy::Offence => b.dps_gain_pct.total_cmp(&a.dps_gain_pct),
            SensitivitySortBy::Defence => b
                .ehp_gain_pct
                .total_cmp(&a.ehp_gain_pct)
                .then_with(|| b.phys_max_hit_gain_pct.total_cmp(&a.phys_max_hit_gain_pct)),
        };
        primary
            .then_with(|| b.composite_weight.total_cmp(&a.composite_weight))
            .then_with(|| a.probe_id.cmp(&b.probe_id))
    });
    for (idx, p) in evaluated.iter_mut().enumerate() {
        p.rank = idx + 1;
    }

    Ok(SensitivityReport {
        milestone: effective_milestone.to_string(),
        weapon_set,
        main_socket_group,
        use_full_dps,
        carrier_slot: carrier.slot,
        carrier_was_empty: carrier.was_empty,
        sort_by: opts.sort_by,
        baseline_full_dps: base_snap.full_dps,
        baseline_combined_dps: base_snap.combined_dps,
        baseline_total_ehp: base_snap.total_ehp,
        baseline_phys_max_hit: base_snap.phys_max_hit,
        all_probes_parsed_cleanly,
        probes: evaluated,
        top_offence_weights,
        top_defence_weights,
    })
}

// ---------------------------------------------------------------------------
// Carrier selection & raw item injection helpers
// ---------------------------------------------------------------------------

struct ProbeCarrier {
    slot: String,
    base_raw: String,
    was_empty: bool,
}

const GLOBAL_CARRIER_SLOTS: &[(&str, &str)] = &[
    ("Belt", "Fine Belt"),
    ("Amulet", "Amber Amulet"),
    ("Ring 1", "Prismatic Ring"),
    ("Ring 2", "Prismatic Ring"),
];

fn select_probe_carrier(spec: &BuildSpec) -> ProbeCarrier {
    // 1. Prefer an empty Belt / Amulet / Ring slot (synthesizing a blank 0-implicit Rare item).
    for &(slot, base_name) in GLOBAL_CARRIER_SLOTS {
        if !spec.items.iter().any(|it| it.slot.as_deref() == Some(slot)) {
            let base_raw = format!(
                "Rarity: RARE\nSensitivity Probe\n{base_name}\nImplicits: 0\n"
            );
            return ProbeCarrier {
                slot: slot.to_string(),
                base_raw,
                was_empty: true,
            };
        }
    }

    // 2. Next prefer an equipped non-unique Belt/Amulet/Ring without Catalyst scaling.
    for &(slot, _) in GLOBAL_CARRIER_SLOTS {
        if let Some(item) = spec.items.iter().find(|it| it.slot.as_deref() == Some(slot))
            && !is_unique_item(&item.raw)
            && !has_catalyst_scaling(&item.raw)
        {
            return ProbeCarrier {
                slot: slot.to_string(),
                base_raw: item.raw.clone(),
                was_empty: false,
            };
        }
    }

    // 3. Next prefer any equipped non-unique Belt/Amulet/Ring.
    for &(slot, _) in GLOBAL_CARRIER_SLOTS {
        if let Some(item) = spec.items.iter().find(|it| it.slot.as_deref() == Some(slot))
            && !is_unique_item(&item.raw)
        {
            return ProbeCarrier {
                slot: slot.to_string(),
                base_raw: item.raw.clone(),
                was_empty: false,
            };
        }
    }

    // 4. Final fallback: first equipped global slot (Belt).
    let item = spec
        .items
        .iter()
        .find(|it| it.slot.as_deref() == Some("Belt"))
        .expect("all four global slots were checked as occupied");
    ProbeCarrier {
        slot: "Belt".to_string(),
        base_raw: item.raw.clone(),
        was_empty: false,
    }
}

fn is_unique_item(raw: &str) -> bool {
    raw.lines().any(|line| {
        let lower = line.trim().to_ascii_lowercase();
        lower == "rarity: unique" || lower == "rarity: relic"
    })
}

fn has_catalyst_scaling(raw: &str) -> bool {
    raw.lines().any(|line| {
        let lower = line.trim().to_ascii_lowercase();
        lower.starts_with("catalyst:")
            || (lower.starts_with("quality (") && lower.contains("modifiers):"))
    })
}

/// Appends a single probe explicit modifier line to `base_raw` without disturbing existing item
/// headers, implicits, or mods.
pub fn append_probe_mod_to_item_raw(base_raw: &str, mod_line: &str) -> String {
    let mut lines: Vec<String> = base_raw.lines().map(ToString::to_string).collect();
    let has_implicits = lines
        .iter()
        .any(|l| l.trim().to_ascii_lowercase().starts_with("implicits:"));
    if !has_implicits {
        lines.push("Implicits: 0".to_string());
    }
    lines.push(mod_line.trim().to_string());
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

#[derive(Debug, Clone, Copy)]
struct SensitivityMetrics {
    full_dps: f64,
    combined_dps: f64,
    total_dps: f64,
    total_dot_dps: f64,
    total_ehp: f64,
    life: f64,
    energy_shield: f64,
    armour: f64,
    evasion: f64,
    phys_max_hit: f64,
    fire_max_hit: f64,
    cold_max_hit: f64,
    lightning_max_hit: f64,
    chaos_max_hit: f64,
    spirit: f64,
    mana: f64,
}

impl SensitivityMetrics {
    fn from_delta(keys: &OutputKeyRegistry, res: &DeltaResult) -> Result<Self> {
        Ok(Self {
            full_dps: delta_optional_f64(keys, res, "FullDPS")?.unwrap_or(0.0),
            combined_dps: delta_optional_f64(keys, res, "CombinedDPS")?.unwrap_or(0.0),
            total_dps: delta_optional_f64(keys, res, "TotalDPS")?.unwrap_or(0.0),
            total_dot_dps: delta_optional_f64(keys, res, "TotalDotDPS")?.unwrap_or(0.0),
            total_ehp: delta_require_f64(keys, res, "TotalEHP")?,
            life: delta_require_f64(keys, res, "Life")?,
            energy_shield: delta_require_f64(keys, res, "EnergyShield")?,
            armour: delta_require_f64(keys, res, "Armour")?,
            evasion: delta_require_f64(keys, res, "Evasion")?,
            phys_max_hit: delta_require_f64(keys, res, "PhysicalMaximumHitTaken")?,
            fire_max_hit: delta_require_f64(keys, res, "FireMaximumHitTaken")?,
            cold_max_hit: delta_require_f64(keys, res, "ColdMaximumHitTaken")?,
            lightning_max_hit: delta_require_f64(keys, res, "LightningMaximumHitTaken")?,
            chaos_max_hit: delta_require_f64(keys, res, "ChaosMaximumHitTaken")?,
            spirit: delta_require_f64(keys, res, "Spirit")?,
            mana: delta_require_f64(keys, res, "Mana")?,
        })
    }
}

fn delta_optional_f64(
    keys: &OutputKeyRegistry,
    delta: &DeltaResult,
    key: &str,
) -> Result<Option<f64>> {
    let meta = keys
        .meta(key)
        .ok_or_else(|| anyhow::anyhow!("output key '{key}' is not recorded in output_keys.json"))?;
    if meta.value_type != "number" {
        bail!("output key '{key}' is not numeric (type={})", meta.value_type);
    }
    Ok(delta.get_f64(key))
}

fn delta_require_f64(keys: &OutputKeyRegistry, delta: &DeltaResult, key: &str) -> Result<f64> {
    delta_optional_f64(keys, delta, key)?
        .ok_or_else(|| anyhow::anyhow!("delta output missing verified numeric key '{key}'"))
}

fn finite_or_zero(v: f64) -> f64 {
    if v.is_finite() { v } else { 0.0 }
}

fn round_metric(v: f64) -> f64 {
    if v.is_finite() {
        (v * 1000.0).round() / 1000.0
    } else {
        v
    }
}
