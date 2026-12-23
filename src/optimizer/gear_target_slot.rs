use std::collections::BTreeMap;

use anyhow::{Context, Result, bail};

use crate::buildspec::BuildSpec;
use crate::guardrails::starter_catalog::{DbBaseEntry, DbModEntry, StarterGearCatalog};
use crate::guardrails::starter_craft::default_base_type_for_slot;
use crate::guardrails::types::parse_raw_item_header;
use crate::guardrails::{GuardrailProfile, OutputKeyRegistry, SurvivabilityFloors, roll_mod_line};
use crate::pob::{DeltaOverride, PobSupervisor};

use super::gear_target::SlotCtx;
use super::gear_target_types::{
    GearGain, GearGoal, GearPickup, GearTarget, GearTargetAffix, GearTargetBase,
};
use super::objective::{
    ObjectiveFlags, ObjectiveMetrics, ObjectiveOutputs, evaluate_outputs_objective_fast,
};
use super::output_proj::objective_delta_opts;
use super::slot_priority::MIN_SCORE_PCT;

const MAX_AFFIXES_PER_KIND: usize = 3;
const MAX_OTHER_BASES: usize = 2;
const TOP_BASES_PER_SUB_TYPE: usize = 3;
const MOVEMENT_SPEED_GROUP: &str = "MovementVelocity";
const PICKUP_LEVELS_AHEAD: u32 = 3;
const PICKUP_MIN_SHARE_OF_BEST: f64 = 0.5;

pub(super) struct Scorer<'a> {
    pub(super) spec: &'a BuildSpec,
    pub(super) profile: &'a GuardrailProfile,
    pub(super) floors: &'a SurvivabilityFloors,
    pub(super) keys: &'a OutputKeyRegistry,
    pub(super) flags: ObjectiveFlags,
    pub(super) base_ov: DeltaOverride,
}

impl Scorer<'_> {
    fn measure(
        &self,
        sup: &mut PobSupervisor,
        slot: &str,
        raws: Vec<Option<String>>,
    ) -> Result<Vec<ObjectiveMetrics>> {
        let overrides: Vec<DeltaOverride> = raws
            .into_iter()
            .map(|raw| DeltaOverride {
                rep_slot_name: raw.is_some().then(|| slot.to_string()),
                rep_item_raw: raw,
                ..self.base_ov.clone()
            })
            .collect();
        let results = sup
            .delta_with_options(&overrides, &objective_delta_opts(true, false))
            .with_context(|| format!("PoB2 delta batch failed for {slot} gear targets"))?;
        if results.len() != overrides.len() {
            bail!(
                "PoB2 worker returned {} results for {} {slot} gear targets",
                results.len(),
                overrides.len()
            );
        }
        results
            .iter()
            .map(|r| {
                evaluate_outputs_objective_fast(
                    self.spec,
                    self.profile,
                    self.floors,
                    self.keys,
                    ObjectiveOutputs::from_delta(r),
                    self.flags,
                )
            })
            .collect()
    }

    fn gain(&self, before: &ObjectiveMetrics, after: &ObjectiveMetrics) -> GearGain {
        let has_skill = self.spec.skills.iter().any(|g| g.enabled);
        GearGain::between(before, after, has_skill)
    }
}

/// A slot's target, the catalog affixes behind it, and the item text of its realistic drop.
pub(super) struct SlotPick<'a> {
    pub(super) target: GearTarget,
    pub(super) drop_raw: String,
    mods: Vec<&'a DbModEntry>,
}

impl<'a> SlotCtx<'a> {
    /// The target for `slot`, measured on the build loaded in the worker. A weapon slot gets none
    /// when PoB2 says this build can't hold its class there, such as a Focus beside a Staff before
    /// the passive that allows it.
    pub(super) fn target(
        &self,
        sup: &mut PobSupervisor,
        slot: &str,
    ) -> Result<Option<SlotPick<'a>>> {
        let (scorer, roll) = (self.scorer, self.template.roll_fraction);
        let bases = self.candidate_bases(slot);
        let Some(first) = bases.first() else {
            return Ok(None);
        };
        if slot.starts_with("Weapon") && !can_hold(sup, slot, &item_raw(first, &[], roll))? {
            return Ok(None);
        }

        let mut raws = vec![None];
        raws.extend(bases.iter().map(|b| Some(item_raw(b, &[], roll))));
        let measured = scorer.measure(sup, slot, raws)?;
        let worn_metrics = &measured[0];
        let shortfalls = measured[1..].iter().map(|m| m.attribute_shortfall());
        let allowed = shortfalls
            .fold(f64::INFINITY, f64::min)
            .max(worn_metrics.attribute_shortfall());
        let mut usable: Vec<(&DbBaseEntry, &ObjectiveMetrics, f64)> = bases
            .into_iter()
            .zip(&measured[1..])
            .filter(|(_, m)| m.attribute_shortfall() <= allowed + 1e-6)
            .map(|(b, m)| (b, m, scorer.gain(worn_metrics, m).score))
            .collect();
        usable.sort_by(|a, b| {
            b.2.total_cmp(&a.2)
                .then_with(|| b.0.req_level.cmp(&a.0.req_level))
                .then_with(|| a.0.name.cmp(&b.0.name))
        });
        let (base, bare_metrics, best_score) = usable[0];
        let worst_score = usable[usable.len() - 1].2;

        let (affixes, mods): (Vec<_>, Vec<_>) = self
            .rank_affixes(sup, slot, base, bare_metrics)?
            .into_iter()
            .unzip();
        let drop_raw = self.drop_on(base, &mods, false);
        let drop_metrics = scorer.measure(sup, slot, vec![Some(drop_raw.clone())])?;
        let target = GearTarget {
            slot: slot.into(),
            worn: item_base(scorer.spec, slot, self.catalog).map(GearTargetBase::from),
            item_type: base.item_type.clone(),
            base: base.into(),
            any_base: usable.len() > 1 && best_score - worst_score < MIN_SCORE_PCT,
            other_bases: other_bases(&usable),
            drop_affix_count: mods.len().min(self.template.affix_count),
            drop: scorer.gain(worn_metrics, &drop_metrics[0]),
            upgrade: false,
            affixes,
            pickups: Vec::new(),
            goal: self.plan.and_then(|p| GearGoal::for_slot(&p.goal, slot)),
        };
        Ok(Some(SlotPick {
            target,
            drop_raw,
            mods,
        }))
    }

    /// [`Self::target`] plus the bases on which a drop with its affixes beats the item in `slot` on
    /// the build loaded in the worker by at least half as much as the slot's best base does.
    pub(super) fn target_with_pickups(
        &self,
        sup: &mut PobSupervisor,
        slot: &str,
    ) -> Result<Option<SlotPick<'a>>> {
        let Some(mut pick) = self.target(sup, slot)? else {
            return Ok(None);
        };
        let bases: Vec<&DbBaseEntry> = self
            .slot_bases(slot, self.level() + PICKUP_LEVELS_AHEAD)
            .collect();
        let mut raws = vec![None, Some(pick.drop_raw.clone())];
        raws.extend(
            bases
                .iter()
                .flat_map(|b| [false, true].map(|magic| Some(self.drop_on(b, &pick.mods, magic)))),
        );
        let measured = self.scorer.measure(sup, slot, raws)?;
        let (worn, drop) = (&measured[0], &measured[1]);
        let allowed = worn.attribute_shortfall().max(drop.attribute_shortfall());
        let score = |m: &ObjectiveMetrics| {
            if m.attribute_shortfall() <= allowed + 1e-6 {
                self.scorer.gain(worn, m).score
            } else {
                f64::NEG_INFINITY
            }
        };
        let mut found: Vec<(f64, f64, &DbBaseEntry)> = bases
            .iter()
            .zip(measured[2..].as_chunks::<2>().0)
            .map(|(base, drops)| (score(&drops[0]), score(&drops[1]), *base))
            .collect();
        found.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.2.name.cmp(&b.2.name)));
        let best = found.first().map_or(0.0, |f| f.0);
        let worth = (best * PICKUP_MIN_SHARE_OF_BEST).max(MIN_SCORE_PCT);
        for (rare, magic, base) in found {
            if rare < worth || pick.target.pickups.iter().any(|p| p.name == base.name) {
                continue;
            }
            pick.target.pickups.push(GearPickup {
                name: base.name.clone(),
                req_level: base.req_level,
                magic: magic >= worth,
            });
        }
        Ok(Some(pick))
    }

    /// A drop on `base` at average rolls with the most wanted of `mods` it can have: a rare with the
    /// milestone's affix count, or a magic item with one prefix and one suffix.
    fn drop_on(&self, base: &DbBaseEntry, mods: &[&DbModEntry], magic: bool) -> String {
        let rolls = |m: &&&DbModEntry| m.spawn_weight(&base.tags) > 0;
        let kept: Vec<&DbModEntry> = if magic {
            [true, false]
                .iter()
                .filter_map(|&prefix| mods.iter().filter(rolls).find(|m| m.is_prefix == prefix))
                .copied()
                .collect()
        } else {
            let wanted = mods.iter().filter(rolls).copied();
            wanted.take(self.template.affix_count).collect()
        };
        item_raw(base, &kept, self.template.roll_fraction)
    }

    /// Every base PoB2 fully measures that fits `slot` at `max_level`.
    fn slot_bases(&self, slot: &str, max_level: u32) -> impl Iterator<Item = &'a DbBaseEntry> {
        let class = match slot {
            s if s == self.main_slot => self.main_class,
            s if s == self.off_slot => self.off_class,
            _ => None,
        };
        let item_type = match class {
            Some(class) => class.item_type.as_str(),
            None if slot.starts_with("Weapon") => "",
            None => default_base_type_for_slot(slot),
        };
        self.catalog.bases_of_type(item_type).filter(move |b| {
            b.is_clean && b.req_level <= max_level && class.is_none_or(|c| same_class(c, b))
        })
    }

    fn candidate_bases(&self, slot: &str) -> Vec<&'a DbBaseEntry> {
        let mut by_sub_type: BTreeMap<Option<&str>, Vec<&DbBaseEntry>> = BTreeMap::new();
        for base in self.slot_bases(slot, self.level()) {
            by_sub_type
                .entry(base.sub_type.as_deref())
                .or_default()
                .push(base);
        }
        by_sub_type
            .into_iter()
            .flat_map(|(sub_type, mut bases)| {
                bases.sort_by_key(|b| std::cmp::Reverse(b.req_level));
                let last = bases.len() - 1;
                bases
                    .into_iter()
                    .enumerate()
                    .filter(move |(i, _)| {
                        sub_type.is_none() || *i < TOP_BASES_PER_SUB_TYPE || *i == last
                    })
                    .map(|(_, b)| b)
            })
            .collect()
    }

    fn rank_affixes(
        &self,
        sup: &mut PobSupervisor,
        slot: &str,
        base: &DbBaseEntry,
        bare: &ObjectiveMetrics,
    ) -> Result<Vec<(GearTargetAffix, &'a DbModEntry)>> {
        let level = self.level();
        let groups: BTreeMap<&str, &DbModEntry> = self
            .catalog
            .mods_by_group
            .iter()
            .filter_map(|(group, tiers)| {
                tiers
                    .iter()
                    .rfind(|m| m.level <= level && m.spawn_weight(&base.tags) > 0)
                    .map(|m| (group.as_str(), m))
            })
            .collect();
        let raws = groups
            .values()
            .map(|m| Some(item_raw(base, &[*m], self.template.roll_fraction)))
            .collect();
        let measured = self.scorer.measure(sup, slot, raws)?;
        let mut ranked: Vec<_> = groups
            .into_iter()
            .zip(&measured)
            .map(|((group, m), after)| {
                let affix = GearTargetAffix {
                    group: group.into(),
                    mod_id: m.id.clone(),
                    is_prefix: m.is_prefix,
                    lines: m.lines.clone(),
                    gain: self.scorer.gain(bare, after),
                };
                (affix, m)
            })
            .filter(|(a, _)| a.group == MOVEMENT_SPEED_GROUP || a.gain.score >= MIN_SCORE_PCT)
            .collect();
        let speed = |a: &GearTargetAffix| a.group == MOVEMENT_SPEED_GROUP;
        ranked.sort_by(|(a, _), (b, _)| {
            speed(b)
                .cmp(&speed(a))
                .then_with(|| b.gain.score.total_cmp(&a.gain.score))
                .then_with(|| a.group.cmp(&b.group))
        });
        let mut kept = [0usize; 2];
        ranked.retain(|(a, _)| {
            let n = &mut kept[usize::from(a.is_prefix)];
            *n += 1;
            *n <= MAX_AFFIXES_PER_KIND
        });
        Ok(ranked)
    }

    fn level(&self) -> u32 {
        u32::from(self.scorer.spec.character.level)
    }
}

/// Whether PoB2 lets the build loaded in the worker equip `raw` in `slot`.
pub(super) fn can_hold(sup: &mut PobSupervisor, slot: &str, raw: &str) -> Result<bool> {
    let valid = sup
        .valid_slots(raw)
        .with_context(|| format!("PoB2 slot check failed for {slot} gear targets"))?;
    Ok(valid.valid_slots.iter().any(|s| s == slot))
}

pub(super) fn same_class(a: &DbBaseEntry, b: &DbBaseEntry) -> bool {
    a.item_type == b.item_type && a.sub_type == b.sub_type
}

pub(super) fn item_base<'a>(
    spec: &BuildSpec,
    slot: &str,
    catalog: &'a StarterGearCatalog,
) -> Option<&'a DbBaseEntry> {
    let item = spec
        .items
        .iter()
        .find(|it| it.slot.as_deref() == Some(slot) && !it.raw.trim().is_empty())?;
    let base_name = parse_raw_item_header(&item.raw).2?;
    catalog.find_base_by_name(&base_name).or_else(|| {
        catalog.resolve_special_base_entry(Some(&base_name), default_base_type_for_slot(slot))
    })
}

fn other_bases(usable: &[(&DbBaseEntry, &ObjectiveMetrics, f64)]) -> Vec<GearTargetBase> {
    let mut seen = vec![usable[0].0];
    for (base, _, _) in &usable[1..] {
        let repeats = |s: &&DbBaseEntry| match &base.sub_type {
            Some(_) => s.sub_type == base.sub_type,
            None => s.implicit_lines == base.implicit_lines,
        };
        if seen.len() <= MAX_OTHER_BASES && !seen.iter().any(repeats) {
            seen.push(base);
        }
    }
    seen[1..].iter().map(|&b| b.into()).collect()
}

fn item_raw(base: &DbBaseEntry, mods: &[&DbModEntry], roll_fraction: f64) -> String {
    let mut lines = vec![
        "Rarity: RARE".to_string(),
        "Gear Target".to_string(),
        base.name.clone(),
        format!("Implicits: {}", base.implicit_lines.len()),
    ];
    lines.extend(
        base.implicit_lines
            .iter()
            .chain(mods.iter().flat_map(|m| &m.lines))
            .map(|l| roll_mod_line(l, roll_fraction)),
    );
    lines.join("\n")
}
