use anyhow::{Context, Result};

use crate::buildspec::{BuildSpec, ItemSpec, MilestoneContext, buildspec_to_xml};
use crate::db::IndexDb;
use crate::guardrails::starter_catalog::{DbBaseEntry, StarterGearCatalog};
use crate::guardrails::{
    GuardrailsFile, MilestonesFile, OutputKeyRegistry, StarterGearMilestoneTemplate,
    StarterGearProfileFile,
};
use crate::pob::{DeltaOverride, PobSupervisor};

use super::gear_target_slot::{Scorer, SlotPick, can_hold, item_base, same_class};
use super::gear_target_types::{GearPlan, GearTarget};
use super::greedy::{spec_has_claimed_life_sustain, spec_has_claimed_mana_sustain};
use super::objective::ObjectiveFlags;
use super::output_proj::validate_objective_keys;
use super::sensitivity::SensitivityReport;
use super::slot_priority::{ARMOUR_AND_JEWELLERY_SLOTS, MIN_SCORE_PCT, weapon_slots};

/// Profiles and registries shared by every slot.
pub(super) struct GearTargetEnv<'a> {
    pub(super) keys: &'a OutputKeyRegistry,
    pub(super) milestones: &'a MilestonesFile,
    pub(super) guardrails: &'a GuardrailsFile,
    pub(super) starter_profiles: &'a StarterGearProfileFile,
}

/// Finds the base and affixes to look for in every equipment slot of the report's weapon set, in
/// the order to upgrade them. The targets form one set: the slot whose realistic drop gains most is
/// filled first, and the rest are measured again on the build wearing it, so slots stop asking for a
/// resistance or leech an earlier one already covers. Gains count DPS, EHP, and progress toward the
/// milestone's failed guardrail floors.
pub(super) fn find_gear_targets(
    sup: &mut PobSupervisor,
    db: &IndexDb,
    env: &GearTargetEnv<'_>,
    spec: &BuildSpec,
    report: &SensitivityReport,
    plan: Option<&GearPlan>,
) -> Result<Vec<GearTarget>> {
    let catalog = StarterGearCatalog::load_or_cached(db)?;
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
    let [main_slot, off_slot] = weapon_slots(report.weapon_set);
    let ctx = SlotCtx {
        scorer: &scorer,
        catalog: &catalog,
        template: env.starter_profiles.for_milestone(&report.milestone)?,
        plan,
        milestone: env
            .milestones
            .get(&report.milestone)?
            .to_milestone_context(),
        main_slot,
        off_slot,
        main_class: weapon_class(spec, plan, main_slot, main_slot, &catalog),
        off_class: weapon_class(spec, plan, main_slot, off_slot, &catalog),
    };
    ctx.pick_set(sup)
}

/// What every slot is measured against. Weapon classes come from the plan when it arms this weapon
/// set, otherwise from the worn gear.
pub(super) struct SlotCtx<'a> {
    pub(super) scorer: &'a Scorer<'a>,
    pub(super) catalog: &'a StarterGearCatalog,
    pub(super) template: &'a StarterGearMilestoneTemplate,
    pub(super) plan: Option<&'a GearPlan>,
    milestone: MilestoneContext,
    pub(super) main_slot: &'a str,
    pub(super) off_slot: &'a str,
    pub(super) main_class: Option<&'a DbBaseEntry>,
    pub(super) off_class: Option<&'a DbBaseEntry>,
}

impl<'a> SlotCtx<'a> {
    /// Every slot's target in upgrade order. A stale measurement is only refreshed when it leads,
    /// because gains rarely grow once another slot is filled. A main hand of a class the character
    /// does not hold yet goes in even when it measures worse, and opens the off-hand beside it.
    fn pick_set(&self, sup: &mut PobSupervisor) -> Result<Vec<GearTarget>> {
        let mut build = self.scorer.spec.clone();
        let mut waiting: Vec<(SlotPick<'a>, usize)> = Vec::new();
        let holds_main = self.holds_main(&build);
        let slots = std::iter::once(self.main_slot)
            .chain(ARMOUR_AND_JEWELLERY_SLOTS)
            .chain(holds_main.then_some(self.off_slot));
        self.load(sup, &build)?;
        for slot in slots {
            waiting.extend(self.target_with_pickups(sup, slot)?.map(|p| (p, 0)));
        }
        let mut round = 0;
        let mut picked = Vec::with_capacity(waiting.len() + 1);
        while let Some(lead) = (0..waiting.len()).reduce(|a, b| {
            let score = |i: usize| waiting[i].0.target.drop.score;
            if score(b) > score(a) { b } else { a }
        }) {
            let (mut pick, measured_in) = waiting.swap_remove(lead);
            if measured_in < round {
                let pickups = pick.target.pickups;
                if let Some(mut fresh) = self.target(sup, &pick.target.slot)? {
                    fresh.target.pickups = pickups;
                    waiting.push((fresh, round));
                }
                continue;
            }
            let new_main = pick.target.slot == self.main_slot && !holds_main;
            pick.target.upgrade = new_main || pick.target.drop.score >= MIN_SCORE_PCT;
            if pick.target.upgrade {
                build = self.equip(sup, &build, &pick.target.slot, &pick.drop_raw)?;
                self.load(sup, &build)?;
                round += 1;
            }
            if new_main {
                let off = self.target_with_pickups(sup, self.off_slot)?;
                waiting.extend(off.map(|p| (p, round)));
            }
            picked.push(pick.target);
        }
        Ok(picked)
    }

    fn load(&self, sup: &mut PobSupervisor, build: &BuildSpec) -> Result<()> {
        let xml = buildspec_to_xml(build, &self.milestone)
            .context("failed to render BuildSpec XML for gear targets")?;
        sup.ensure_loaded_xml_fast(&xml)
            .context("failed to load BuildSpec into PoB2 worker for gear targets")?;
        Ok(())
    }

    /// `build` wearing `raw` in `slot`. A new main hand takes off an off-hand that PoB2 does not
    /// allow beside it.
    fn equip(
        &self,
        sup: &mut PobSupervisor,
        build: &BuildSpec,
        slot: &str,
        raw: &str,
    ) -> Result<BuildSpec> {
        let mut next = build.clone();
        next.items.retain(|it| it.slot.as_deref() != Some(slot));
        next.items.push(ItemSpec {
            key: format!(
                "gear-target-{}",
                slot.to_ascii_lowercase().replace(' ', "-")
            ),
            slot: Some(slot.into()),
            raw: raw.into(),
            ..Default::default()
        });
        let is_off = |it: &ItemSpec| it.slot.as_deref() == Some(self.off_slot);
        if slot == self.main_slot
            && let Some(at) = next.items.iter().position(is_off)
        {
            let off = next.items.remove(at);
            self.load(sup, &next)?;
            if can_hold(sup, self.off_slot, &off.raw)? {
                next.items.push(off);
            }
        }
        Ok(next)
    }

    fn holds_main(&self, build: &BuildSpec) -> bool {
        self.main_class.is_none_or(|class| {
            item_base(build, self.main_slot, self.catalog).is_some_and(|b| same_class(b, class))
        })
    }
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
