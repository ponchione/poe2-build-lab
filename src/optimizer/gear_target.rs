use std::collections::BTreeMap;

use anyhow::{Context, Result, bail};

use crate::buildspec::{BuildSpec, ItemSpec, buildspec_to_xml};
use crate::db::IndexDb;
use crate::guardrails::starter_catalog::{DbBaseEntry, DbModEntry, StarterGearCatalog};
use crate::guardrails::starter_craft::default_base_type_for_slot;
use crate::guardrails::types::parse_raw_item_header;
use crate::guardrails::{
    GuardrailProfile, GuardrailsFile, MilestonesFile, OutputKeyRegistry,
    StarterGearMilestoneTemplate, StarterGearProfileFile, SurvivabilityFloors, roll_mod_line,
};
use crate::pob::{DeltaOverride, PobSupervisor};

use super::gear_target_types::{
    GearGain, GearGoal, GearPlan, GearTarget, GearTargetAffix, GearTargetBase,
};
use super::greedy::{spec_has_claimed_life_sustain, spec_has_claimed_mana_sustain};
use super::objective::{
    ObjectiveFlags, ObjectiveMetrics, ObjectiveOutputs, evaluate_outputs_objective_fast,
};
use super::output_proj::{objective_delta_opts, validate_objective_keys};
use super::sensitivity::SensitivityReport;
use super::slot_priority::{ARMOUR_AND_JEWELLERY_SLOTS, MIN_SCORE_PCT, weapon_slots};

const MAX_AFFIXES_PER_KIND: usize = 3;
const MAX_OTHER_BASES: usize = 2;
const TOP_BASES_PER_SUB_TYPE: usize = 3;
const MOVEMENT_SPEED_GROUP: &str = "MovementVelocity";

/// Profiles and registries shared by every slot.
pub(super) struct GearTargetEnv<'a> {
    pub(super) keys: &'a OutputKeyRegistry,
    pub(super) milestones: &'a MilestonesFile,
    pub(super) guardrails: &'a GuardrailsFile,
    pub(super) starter_profiles: &'a StarterGearProfileFile,
}

struct Scorer<'a> {
    spec: &'a BuildSpec,
    profile: &'a GuardrailProfile,
    floors: &'a SurvivabilityFloors,
    keys: &'a OutputKeyRegistry,
    flags: ObjectiveFlags,
    base_ov: DeltaOverride,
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

/// Finds the base and affixes to look for in every equipment slot of the report's weapon set.
/// Each usable base at the character's level is measured by PoB2 in place of the worn item, then
/// every affix that rolls on the best base is measured on it. Gains count DPS, EHP, and progress
/// toward the milestone's failed guardrail floors. An off-hand that needs a main hand the
/// character does not hold yet is measured alongside that main hand's target.
pub(super) fn find_gear_targets(
    sup: &mut PobSupervisor,
    db: &IndexDb,
    env: &GearTargetEnv<'_>,
    spec: &BuildSpec,
    report: &SensitivityReport,
    plan: Option<&GearPlan>,
) -> Result<Vec<GearTarget>> {
    let catalog = StarterGearCatalog::load_or_cached(db)?;
    let template = env.starter_profiles.for_milestone(&report.milestone)?;
    let profile = env.guardrails.get(match spec.meta.profile.trim() {
        "" => &env.guardrails.default_profile,
        name => name,
    })?;
    validate_objective_keys(env.keys)?;
    let scorer = Scorer {
        spec,
        profile,
        floors: profile.survivability_for_milestone(&report.milestone)?,
        keys: env.keys,
        flags: ObjectiveFlags {
            clear_primary_dps_none: None,
            has_claimed_mana_sustain: spec_has_claimed_mana_sustain(spec, profile),
            has_claimed_life_sustain: spec_has_claimed_life_sustain(spec, profile),
            keys_validated: true,
        },
        base_ov: DeltaOverride {
            weapon_set: Some(report.weapon_set),
            main_socket_group: Some(report.main_socket_group),
            use_full_dps: Some(report.use_full_dps),
            skip_ehp: Some(false),
            ..Default::default()
        },
    };
    let milestone_ctx = env
        .milestones
        .get(&report.milestone)?
        .to_milestone_context();
    let load = |sup: &mut PobSupervisor, spec: &BuildSpec| -> Result<()> {
        let xml = buildspec_to_xml(spec, &milestone_ctx)
            .context("failed to render BuildSpec XML for gear targets")?;
        sup.ensure_loaded_xml(&xml)
            .context("failed to load BuildSpec into PoB2 worker for gear targets")?;
        Ok(())
    };
    let [main_slot, off_slot] = weapon_slots(report.weapon_set);
    let main_class = weapon_class(spec, plan, main_slot, main_slot, &catalog);
    let mut off_class = weapon_class(spec, plan, main_slot, off_slot, &catalog);
    let ctx = SlotCtx {
        scorer: &scorer,
        catalog: &catalog,
        template,
        plan,
    };

    load(sup, spec)?;
    let main = ctx.target(sup, main_slot, main_class)?;
    let mut out = Vec::new();
    for slot in ARMOUR_AND_JEWELLERY_SLOTS {
        out.extend(ctx.target(sup, slot, None)?.map(|(t, _)| t));
    }
    let wears = |slot: &str, class: Option<&DbBaseEntry>| {
        class.is_none_or(|c| item_base(spec, slot, &catalog).is_some_and(|w| same_class(w, c)))
    };
    let mut paired = spec.clone();
    if off_class.is_some() && !wears(main_slot, main_class) {
        let weapons = [Some(main_slot), Some(off_slot)];
        paired
            .items
            .retain(|it| !weapons.contains(&it.slot.as_deref()));
        if let Some((_, drop_raw)) = &main {
            paired.items.push(ItemSpec {
                key: "gear-target-main-hand".into(),
                slot: Some(main_slot.into()),
                raw: drop_raw.clone(),
                ..Default::default()
            });
            load(sup, &paired)?;
            let worn_off = spec
                .items
                .iter()
                .find(|it| it.slot.as_deref() == Some(off_slot))
                .filter(|_| wears(off_slot, off_class));
            if let Some(off) = worn_off
                && can_hold(sup, off_slot, &off.raw)?
            {
                paired.items.push(off.clone());
                load(sup, &paired)?;
            }
        } else {
            off_class = None;
        }
    }
    out.extend(main.map(|(t, _)| t));
    out.extend(ctx.target(sup, off_slot, off_class)?.map(|(t, _)| t));
    Ok(out)
}

struct SlotCtx<'a> {
    scorer: &'a Scorer<'a>,
    catalog: &'a StarterGearCatalog,
    template: &'a StarterGearMilestoneTemplate,
    plan: Option<&'a GearPlan>,
}

impl<'a> SlotCtx<'a> {
    /// The target for `slot` and the item text of its realistic drop, measured on the build loaded
    /// in the worker. Weapon slots need the `class` to look for, and get no target when PoB2 says
    /// this build can't hold that class there, such as a Focus beside a Staff before the passive
    /// that allows it.
    fn target(
        &self,
        sup: &mut PobSupervisor,
        slot: &str,
        class: Option<&DbBaseEntry>,
    ) -> Result<Option<(GearTarget, String)>> {
        let (scorer, roll) = (self.scorer, self.template.roll_fraction);
        let worn = item_base(scorer.spec, slot, self.catalog);
        let bases = self.candidate_bases(slot, class);
        let Some(first) = bases.first() else {
            return Ok(None);
        };
        if class.is_some() && !can_hold(sup, slot, &item_raw(first, &[], roll))? {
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

        let affixes = self.rank_affixes(sup, slot, base, bare_metrics)?;
        let drop_mods: Vec<&DbModEntry> = affixes
            .iter()
            .take(self.template.affix_count)
            .map(|(_, m)| *m)
            .collect();
        let drop_raw = item_raw(base, &drop_mods, roll);
        let drop_metrics = scorer.measure(sup, slot, vec![Some(drop_raw.clone())])?;
        let target = GearTarget {
            slot: slot.into(),
            worn: worn.map(GearTargetBase::from),
            item_type: base.item_type.clone(),
            base: base.into(),
            any_base: usable.len() > 1 && best_score - worst_score < MIN_SCORE_PCT,
            other_bases: other_bases(&usable),
            drop_affix_count: drop_mods.len(),
            drop: scorer.gain(worn_metrics, &drop_metrics[0]),
            affixes: affixes.into_iter().map(|(a, _)| a).collect(),
            goal: self.plan.and_then(|p| GearGoal::for_slot(&p.goal, slot)),
        };
        Ok(Some((target, drop_raw)))
    }

    fn candidate_bases(&self, slot: &str, class: Option<&DbBaseEntry>) -> Vec<&'a DbBaseEntry> {
        let item_type = match class {
            Some(class) => &class.item_type,
            None if slot.starts_with("Weapon") => return Vec::new(),
            None => default_base_type_for_slot(slot),
        };
        let level = self.level();
        let mut by_sub_type: BTreeMap<Option<&str>, Vec<&DbBaseEntry>> = BTreeMap::new();
        for base in self.catalog.bases_of_type(item_type).filter(|b| {
            b.is_clean && b.req_level <= level && class.is_none_or(|c| same_class(c, b))
        }) {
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
fn can_hold(sup: &mut PobSupervisor, slot: &str, raw: &str) -> Result<bool> {
    let valid = sup
        .valid_slots(raw)
        .with_context(|| format!("PoB2 slot check failed for {slot} gear targets"))?;
    Ok(valid.valid_slots.iter().any(|s| s == slot))
}

fn same_class(a: &DbBaseEntry, b: &DbBaseEntry) -> bool {
    a.item_type == b.item_type && a.sub_type == b.sub_type
}

/// The weapon or off-hand class to look for: the plan's when it arms this weapon set (including
/// no off-hand for a two-hander), otherwise the class worn now.
fn weapon_class<'a>(
    spec: &BuildSpec,
    plan: Option<&GearPlan>,
    main_slot: &str,
    slot: &str,
    catalog: &'a StarterGearCatalog,
) -> Option<&'a DbBaseEntry> {
    let source = plan
        .map(|p| &p.current)
        .filter(|p| item_base(p, main_slot, catalog).is_some())
        .unwrap_or(spec);
    item_base(source, slot, catalog)
}

fn item_base<'a>(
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
