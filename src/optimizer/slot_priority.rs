use std::collections::HashSet;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, buildspec_to_xml};
use crate::copilot::MetricDelta;
use crate::db::IndexDb;
use crate::guardrails::starter_catalog::{DbBaseEntry, StarterGearCatalog};
use crate::guardrails::starter_craft::default_base_type_for_slot;
use crate::guardrails::types::parse_raw_item_header;
use crate::guardrails::{MilestonesFile, OutputKeyRegistry, roll_mod_line};
use crate::pob::{DeltaOverride, DeltaRequestOptions, PobSupervisor};

use super::item_affixes::{AffixKind, ItemAffixes};
use super::output_proj::SENSITIVITY_OUTPUT_KEYS;
use super::sensitivity::{SensitivityMetrics, SensitivityReport};

pub(super) const ARMOUR_AND_JEWELLERY_SLOTS: [&str; 8] = [
    "Helmet",
    "Body Armour",
    "Gloves",
    "Boots",
    "Amulet",
    "Ring 1",
    "Ring 2",
    "Belt",
];
const MAX_AFFIXES_PER_SLOT: usize = 10;
pub(super) const MIN_SCORE_PCT: f64 = 0.05;

/// How a ranked affix would be applied to the item worn in a slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AffixAction {
    Add,
    Upgrade,
    Swap,
}

/// An existing affix that an upgrade or swap replaces, with its measured removal cost.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplacedAffix {
    pub lines: Vec<String>,
    pub worth: f64,
}

/// One affix family ranked for one equipment slot by its PoB2-measured gain at the best tier
/// that can roll on the slot's base at the character's level, rolled to the top of its range.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SlotAffixPriority {
    pub rank: usize,
    pub group: String,
    pub mod_id: String,
    pub is_prefix: bool,
    pub tier_level: u32,
    pub lines: Vec<String>,
    pub dps_gain_pct: f64,
    pub ehp_gain_pct: f64,
    /// `max(0, dps_gain_pct) + max(0, ehp_gain_pct)`, the same weight as the probe ranking.
    pub score: f64,
    pub action: AffixAction,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replaces: Vec<ReplacedAffix>,
}

/// Ranked affixes to chase on one equipment slot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SlotStatPriority {
    pub slot: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// `true` when affixes were measured against the equipped item; `false` when the slot is empty
    /// and they were added to a blank base, keeping only affixes every base of that type can roll.
    pub equipped: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_prefixes: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_suffixes: Option<u8>,
    pub affixes: Vec<SlotAffixPriority>,
}

/// Top single-affix change for an equipped, unlocked slot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NextUpgrade {
    pub slot: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    #[serde(flatten)]
    pub affix: SlotAffixPriority,
}

struct SlotCarrier<'a> {
    raw: String,
    base: &'a DbBaseEntry,
    tag_sets: Vec<&'a HashSet<String>>,
    equipped: bool,
    affixes: Option<ItemAffixes>,
}

struct SlotDeltaCtx<'a> {
    keys: &'a OutputKeyRegistry,
    report: &'a SensitivityReport,
    rank_dps: bool,
    slot: &'a str,
    base_ov: &'a DeltaOverride,
    delta_opts: &'a DeltaRequestOptions<'a>,
}

impl SlotDeltaCtx<'_> {
    fn override_raw(&self, raw: String) -> DeltaOverride {
        DeltaOverride {
            rep_slot_name: Some(self.slot.to_string()),
            rep_item_raw: Some(raw),
            ..self.base_ov.clone()
        }
    }
}

/// Ranks the affixes worth chasing on each equipment slot of the report's weapon set. Each
/// affix's best tier at `spec.character.level` is measured by PoB2 against the item worn in that
/// slot as an add, upgrade, or swap (or added to a blank base when the slot is empty). Locked
/// unique and corrupted items return a note with no affixes. A build without an enabled skill
/// group ranks on EHP alone, since PoB2 would only measure its default attack.
pub(super) fn rank_slot_affixes(
    sup: &mut PobSupervisor,
    db: &IndexDb,
    keys: &OutputKeyRegistry,
    milestones: &MilestonesFile,
    spec: &BuildSpec,
    report: &SensitivityReport,
) -> Result<Vec<SlotStatPriority>> {
    let catalog = StarterGearCatalog::load_or_cached(db)?;
    let item_level = u32::from(spec.character.level);
    let milestone_ctx = milestones.get(&report.milestone)?.to_milestone_context();
    let xml = buildspec_to_xml(spec, &milestone_ctx)
        .context("failed to render BuildSpec XML for slot stat priorities")?;
    sup.ensure_loaded_xml(&xml)
        .context("failed to load BuildSpec into PoB2 worker for slot stat priorities")?;
    let base_ov = DeltaOverride {
        weapon_set: Some(report.weapon_set),
        main_socket_group: Some(report.main_socket_group),
        use_full_dps: Some(report.use_full_dps),
        skip_ehp: Some(false),
        ..Default::default()
    };
    let delta_opts = DeltaRequestOptions {
        output_keys: Some(SENSITIVITY_OUTPUT_KEYS),
        include_skill_dps: Some(false),
        include_minion_outputs: Some(true),
        include_requirement_warnings: Some(false),
    };
    let rank_dps = spec.skills.iter().any(|g| g.enabled);
    let mut groups: Vec<_> = catalog.mods_by_group.iter().collect();
    groups.sort_by(|a, b| a.0.cmp(b.0));

    let mut out = Vec::new();
    for slot in weapon_slots(report.weapon_set)
        .into_iter()
        .chain(ARMOUR_AND_JEWELLERY_SLOTS)
    {
        let carrier = match slot_carrier(spec, slot, item_level, &catalog) {
            Ok(c) => c,
            Err(note) => {
                out.push(SlotStatPriority {
                    slot: slot.into(),
                    base: None,
                    equipped: false,
                    note: Some(note),
                    open_prefixes: None,
                    open_suffixes: None,
                    affixes: Vec::new(),
                });
                continue;
            }
        };
        if let Some(note) = carrier.affixes.as_ref().and_then(|a| a.locked) {
            out.push(SlotStatPriority {
                slot: slot.into(),
                base: Some(carrier.base.name.clone()),
                equipped: true,
                note: Some(note.into()),
                open_prefixes: None,
                open_suffixes: None,
                affixes: Vec::new(),
            });
            continue;
        }
        let ctx = SlotDeltaCtx {
            keys,
            report,
            rank_dps,
            slot,
            base_ov: &base_ov,
            delta_opts: &delta_opts,
        };
        let worth = match carrier.affixes.as_ref() {
            Some(parsed) => measure_affix_worths(sup, &ctx, &carrier.raw, parsed)?,
            None => Vec::new(),
        };
        let mut plans = Vec::new();
        for &(group, tiers) in &groups {
            let Some(m) = tiers.iter().rfind(|m| {
                m.level <= item_level && carrier.tag_sets.iter().all(|t| m.spawn_weight(t) > 0)
            }) else {
                continue;
            };
            let lines: Vec<String> = m.lines.iter().map(|l| roll_mod_line(l, 1.0)).collect();
            let planned = match carrier.affixes.as_ref() {
                Some(p) => p.plan_candidate(
                    &carrier.raw,
                    group,
                    m.is_prefix,
                    &lines,
                    &worth,
                    MIN_SCORE_PCT + 1e-9,
                ),
                None => Some((
                    AffixAction::Add,
                    Vec::new(),
                    format!("{}\n{}", carrier.raw, lines.join("\n")),
                )),
            };
            if let Some((action, replaces, edited_raw)) = planned {
                plans.push((group.as_str(), m, lines, action, replaces, edited_raw));
            }
        }
        let mut affixes = Vec::new();
        if !plans.is_empty() {
            let mut overrides = vec![ctx.override_raw(carrier.raw.clone())];
            overrides.extend(plans.iter().map(|p| ctx.override_raw(p.5.clone())));
            let results = run_batch(sup, slot, &overrides, &delta_opts)?;
            let base_snap = SensitivityMetrics::from_delta(keys, &results[0])?;
            for ((group, m, lines, action, replaces, _), res) in
                plans.into_iter().zip(&results[1..])
            {
                let cand = SensitivityMetrics::from_delta(keys, res)?;
                let (dps_pct, ehp_pct) =
                    delta_pcts(&base_snap, &cand, report.use_full_dps, rank_dps);
                let (dps_gain_pct, ehp_gain_pct) = (round3(dps_pct), round3(ehp_pct));
                let score = round3(dps_gain_pct.max(0.0) + ehp_gain_pct.max(0.0));
                if score >= MIN_SCORE_PCT {
                    affixes.push(SlotAffixPriority {
                        rank: 0,
                        group: group.into(),
                        mod_id: m.id.clone(),
                        is_prefix: m.is_prefix,
                        tier_level: m.level,
                        lines,
                        dps_gain_pct,
                        ehp_gain_pct,
                        score,
                        action,
                        replaces,
                    });
                }
            }
        }
        affixes.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a.group.cmp(&b.group))
        });
        affixes.truncate(MAX_AFFIXES_PER_SLOT);
        for (idx, affix) in affixes.iter_mut().enumerate() {
            affix.rank = idx + 1;
        }
        out.push(SlotStatPriority {
            slot: slot.into(),
            base: Some(carrier.base.name.clone()),
            equipped: carrier.equipped,
            note: None,
            open_prefixes: carrier.affixes.as_ref().map(|a| a.open(AffixKind::Prefix)),
            open_suffixes: carrier.affixes.as_ref().map(|a| a.open(AffixKind::Suffix)),
            affixes,
        });
    }
    Ok(out)
}

fn run_batch(
    sup: &mut PobSupervisor,
    slot: &str,
    overrides: &[DeltaOverride],
    opts: &DeltaRequestOptions<'_>,
) -> Result<Vec<crate::pob::DeltaResult>> {
    let results = sup
        .delta_with_options(overrides, opts)
        .with_context(|| format!("PoB2 delta batch failed for {slot} stat priorities"))?;
    if results.len() != overrides.len() {
        bail!(
            "PoB2 worker returned {} results for {} {slot} overrides",
            results.len(),
            overrides.len()
        );
    }
    Ok(results)
}

fn measure_affix_worths(
    sup: &mut PobSupervisor,
    ctx: &SlotDeltaCtx<'_>,
    raw: &str,
    parsed: &ItemAffixes,
) -> Result<Vec<f64>> {
    let removable: Vec<usize> = parsed
        .affixes
        .iter()
        .enumerate()
        .filter(|(_, a)| a.kind != AffixKind::Unknown && !a.fractured)
        .map(|(i, _)| i)
        .collect();
    let mut worth = vec![0.0; parsed.affixes.len()];
    if removable.is_empty() {
        return Ok(worth);
    }
    let mut overrides = vec![ctx.override_raw(raw.to_string())];
    overrides.extend(
        removable
            .iter()
            .map(|&i| ctx.override_raw(parsed.edit(raw, Some(&parsed.affixes[i]), &[]))),
    );
    let results = run_batch(sup, ctx.slot, &overrides, ctx.delta_opts)?;
    let base_snap = SensitivityMetrics::from_delta(ctx.keys, &results[0])?;
    for (idx, res) in removable.into_iter().zip(&results[1..]) {
        let cand = SensitivityMetrics::from_delta(ctx.keys, res)?;
        let (dps_pct, ehp_pct) =
            delta_pcts(&base_snap, &cand, ctx.report.use_full_dps, ctx.rank_dps);
        worth[idx] = round3((-dps_pct).max(0.0) + (-ehp_pct).max(0.0));
    }
    Ok(worth)
}

fn delta_pcts(
    base: &SensitivityMetrics,
    cand: &SensitivityMetrics,
    use_full_dps: bool,
    rank_dps: bool,
) -> (f64, f64) {
    let dps_pct = if rank_dps {
        let d = if use_full_dps && base.full_dps.abs() > 1e-9 {
            MetricDelta::compute(base.full_dps, cand.full_dps)
        } else {
            MetricDelta::compute(base.combined_dps, cand.combined_dps)
        };
        d.pct.unwrap_or(0.0)
    } else {
        0.0
    };
    (
        dps_pct,
        MetricDelta::compute(base.total_ehp, cand.total_ehp)
            .pct
            .unwrap_or(0.0),
    )
}

pub(super) fn weapon_slots(weapon_set: u8) -> [&'static str; 2] {
    match weapon_set {
        2 => ["Weapon 1 Swap", "Weapon 2 Swap"],
        3 => ["Weapon 1 Set 3", "Weapon 2 Set 3"],
        _ => ["Weapon 1", "Weapon 2"],
    }
}

fn slot_carrier<'a>(
    spec: &BuildSpec,
    slot: &str,
    item_level: u32,
    catalog: &'a StarterGearCatalog,
) -> std::result::Result<SlotCarrier<'a>, String> {
    if let Some(item) = spec
        .items
        .iter()
        .find(|it| it.slot.as_deref() == Some(slot) && !it.raw.trim().is_empty())
    {
        let (_, _, base_name) = parse_raw_item_header(&item.raw);
        let base = base_name
            .as_deref()
            .and_then(|n| catalog.find_base_by_name(n))
            .or_else(|| {
                catalog.resolve_special_base_entry(
                    base_name.as_deref(),
                    default_base_type_for_slot(slot),
                )
            })
            .ok_or_else(|| "equipped item's base type is not in the game data".to_string())?;
        let raw = item.raw.trim_end().to_string();
        let affixes = ItemAffixes::parse(&raw, base, catalog);
        return Ok(SlotCarrier {
            raw,
            base,
            tag_sets: vec![&base.tags],
            equipped: true,
            affixes: Some(affixes),
        });
    }
    if slot.starts_with("Weapon") {
        return Err("empty".to_string());
    }
    let item_type = default_base_type_for_slot(slot);
    let mut per_sub_type: Vec<&DbBaseEntry> = Vec::new();
    for base in catalog
        .bases_of_type(item_type)
        .filter(|b| b.is_clean && b.req_level <= item_level)
    {
        match per_sub_type
            .iter_mut()
            .find(|b| b.sub_type == base.sub_type)
        {
            Some(kept) if kept.req_level < base.req_level => *kept = base,
            Some(_) => {}
            None => per_sub_type.push(base),
        }
    }
    let Some(base) = per_sub_type.first().copied() else {
        return Err(format!(
            "no {item_type} base is available at level {item_level}"
        ));
    };
    Ok(SlotCarrier {
        raw: format!("Rarity: RARE\nStat Priority\n{}\nImplicits: 0", base.name),
        base,
        tag_sets: per_sub_type.iter().map(|b| &b.tags).collect(),
        equipped: false,
        affixes: None,
    })
}

pub(super) fn round3(v: f64) -> f64 {
    if v.is_finite() {
        (v * 1000.0).round() / 1000.0
    } else {
        v
    }
}
