use std::collections::{BTreeMap, BTreeSet};
use std::ops::RangeInclusive;

use crate::buildspec::{BuildSpec, milestone_display_label};
use crate::character::validate::non_empty_trimmed;
use crate::db::{IndexDb, is_shield_type};
use crate::guardrails::MilestoneProfile;
use crate::pob::OutputScalar;

use super::skill_roadmap_meta::{
    LiveSkillIndex, ResolvedGroup, SkillRoadmapOption, SkillRoadmapOptionalAct,
};
use super::skill_roadmap_options_catalog::{
    CatalogGem, OptionalGemCatalog, extract_elems, extract_mechs, load_or_cache_optional_catalog,
};
use super::skill_roadmap_options_score::{BuildProfile, ScoredOption, score_candidate};

const MAX_OPTIONS_PER_ACT: usize = 7;

#[derive(Debug, Clone, Default)]
pub struct BuildOptionContext {
    pub str_val: f64,
    pub dex_val: f64,
    pub int_val: f64,
    pub spirit_total: f64,
    pub spirit_unreserved: f64,
    pub evasion: f64,
    pub armour: f64,
    pub energy_shield: f64,
}

impl BuildOptionContext {
    /// Extract character attributes, Spirit headroom, and defensive profile from PoB2 outputs.
    pub fn from_eval_outputs(outputs: &BTreeMap<String, OutputScalar>) -> Self {
        let num = |k: &str| outputs.get(k).and_then(OutputScalar::as_f64).unwrap_or(0.0);
        Self {
            str_val: num("Str"),
            dex_val: num("Dex"),
            int_val: num("Int"),
            spirit_total: num("Spirit"),
            spirit_unreserved: num("SpiritUnreserved"),
            evasion: num("Evasion"),
            armour: num("Armour"),
            energy_shield: num("EnergyShield"),
        }
    }
}

fn infer_class_attrs(class_name: &str, core_gems: &[&CatalogGem]) -> (f64, f64, f64) {
    let (mut s, mut d, mut i) = (0.0, 0.0, 0.0);
    for g in core_gems {
        s += g.req_str;
        d += g.req_dex;
        i += g.req_int;
    }
    if s > 0.0 || d > 0.0 || i > 0.0 {
        return (s, d, i);
    }
    match class_name.to_ascii_lowercase().as_str() {
        "ranger" | "huntress" => (10.0, 40.0, 10.0),
        "warrior" => (40.0, 10.0, 10.0),
        "sorceress" | "witch" => (10.0, 10.0, 40.0),
        "monk" => (10.0, 30.0, 30.0),
        "mercenary" => (30.0, 30.0, 10.0),
        "druid" => (30.0, 10.0, 30.0),
        _ => (20.0, 20.0, 20.0),
    }
}

fn build_profile(
    base_spec: &BuildSpec,
    loaded_spec: &BuildSpec,
    stage_groups: &[(String, &MilestoneProfile, Vec<ResolvedGroup>)],
    ctx: Option<&BuildOptionContext>,
    catalog: &OptionalGemCatalog,
) -> BuildProfile {
    let mut planned_keys = BTreeSet::new();
    let mut core_gems: Vec<&CatalogGem> = Vec::new();
    let mut all_gems: Vec<&CatalogGem> = Vec::new();
    let mut seen_core = BTreeSet::new();

    let gems = [base_spec, loaded_spec]
        .into_iter()
        .flat_map(|spec| &spec.skills)
        .filter(|grp| grp.enabled)
        .flat_map(|grp| &grp.gems)
        .filter(|gem| gem.enabled);
    for gem in gems {
        let key = non_empty_trimmed(Some(&gem.id))
            .or(gem.name_spec.as_deref())
            .unwrap_or("");
        if let Some(cg) = catalog.lookup(key) {
            let low = cg.id.to_ascii_lowercase();
            planned_keys.insert(low.clone());
            all_gems.push(cg);
            if !cg.is_spirit && seen_core.insert(low) {
                core_gems.push(cg);
            }
        }
    }
    for (_, _, groups) in stage_groups {
        for grp in groups {
            planned_keys.insert(grp.active_key.to_ascii_lowercase());
            if let Some(cg) = catalog.lookup(&grp.active_key) {
                planned_keys.insert(cg.id.to_ascii_lowercase());
            }
        }
    }

    let mut weapon_classes = BTreeSet::new();
    let mut has_shield = false;
    for item in loaded_spec.items.iter().chain(&base_spec.items) {
        let in_hand = item
            .slot
            .as_deref()
            .is_some_and(|s| s.starts_with("Weapon "));
        if !in_hand {
            continue;
        }
        match catalog.detect_item_base_type(&item.raw).as_deref() {
            Some(base) if is_shield_type(base) => has_shield = true,
            Some("Quiver" | "Focus") | None => {}
            Some(base) => {
                weapon_classes.insert(base.to_string());
            }
        }
    }
    for cg in &core_gems {
        weapon_classes.extend(cg.weapon_types.iter().cloned());
    }

    let is_attack = core_gems
        .iter()
        .any(|g| g.skill_types.contains("Attack") || g.gem_type == "attack");
    let is_spell = core_gems
        .iter()
        .any(|g| g.skill_types.contains("Spell") || g.gem_type == "spell");
    let is_melee = core_gems.iter().any(|g| g.skill_types.contains("Melee"));
    let is_repeatable_bow_spear = core_gems.iter().any(|g| {
        (g.skill_types.contains("Bow") || g.skill_types.contains("Spear"))
            && g.tags.contains("repeatable")
    });
    let is_minion = all_gems
        .iter()
        .any(|g| g.gem_type == "minion" || g.skill_types.contains("Minion"));
    let is_shapeshift = all_gems
        .iter()
        .any(|g| g.skill_types.contains("Shapeshift"));

    let mut core_mechs = BTreeSet::new();
    let mut core_elems = BTreeSet::new();
    let mut core_skill_names = Vec::new();
    for cg in &core_gems {
        core_mechs.extend(extract_mechs(cg));
        core_elems.extend(extract_elems(cg));
        if cg.name_lower.len() >= 4 {
            core_skill_names.push(cg.name_lower.clone());
        }
    }

    let (str_val, dex_val, int_val) = if let Some(c) = ctx
        && (c.str_val > 0.0 || c.dex_val > 0.0 || c.int_val > 0.0)
    {
        (c.str_val, c.dex_val, c.int_val)
    } else {
        infer_class_attrs(&loaded_spec.character.class, &core_gems)
    };
    let primary_attr = if dex_val >= str_val && dex_val >= int_val {
        "dex"
    } else if int_val >= str_val && int_val >= dex_val {
        "int"
    } else {
        "str"
    };

    let (uses_evasion, uses_armour, uses_es) = if let Some(c) = ctx
        && (c.evasion > 0.0 || c.armour > 0.0 || c.energy_shield > 0.0)
    {
        let peak = c.evasion.max(c.armour).max(c.energy_shield).max(1.0);
        (
            c.evasion >= peak * 0.25,
            c.armour >= peak * 0.25,
            c.energy_shield >= peak * 0.20,
        )
    } else {
        (
            primary_attr == "dex",
            primary_attr == "str",
            primary_attr == "int",
        )
    };

    let (spirit_total, spirit_unreserved) = match ctx {
        Some(c) if c.spirit_total > 0.0 => (
            Some(c.spirit_total.round().max(0.0) as u32),
            Some(c.spirit_unreserved.round().max(0.0) as u32),
        ),
        _ => (None, None),
    };

    BuildProfile {
        planned_keys,
        core_skill_names,
        weapon_classes,
        has_shield,
        is_attack,
        is_spell,
        is_melee,
        is_repeatable_bow_spear,
        is_minion,
        is_shapeshift,
        core_mechs,
        core_elems,
        uses_evasion,
        uses_armour,
        uses_es,
        primary_attr,
        str_val,
        dex_val,
        int_val,
        spirit_total,
        spirit_unreserved,
    }
}

fn format_req_label(gem: &CatalogGem, p: &BuildProfile) -> String {
    let mut parts = Vec::new();
    if gem.req_str > 0.0 {
        parts.push("Str");
    }
    if gem.req_dex > 0.0 {
        parts.push("Dex");
    }
    if gem.req_int > 0.0 {
        parts.push("Int");
    }
    let attr_mix = if parts.is_empty() {
        "Any".to_string()
    } else {
        parts.join("/")
    };
    let max_stat = p.str_val.max(p.dex_val).max(p.int_val).max(1.0);
    let on_stat = (gem.req_str == 0.0 || p.str_val >= max_stat * 0.45)
        && (gem.req_dex == 0.0 || p.dex_val >= max_stat * 0.45)
        && (gem.req_int == 0.0 || p.int_val >= max_stat * 0.45);
    let stat_note = if on_stat { "On-stat" } else { "Off-stat" };
    if gem.is_spirit && gem.spirit_cost > 0 {
        match (p.spirit_total, p.spirit_unreserved) {
            (Some(_), Some(unres)) if unres >= gem.spirit_cost => {
                format!(
                    "{} Spirit · Fits {unres} spare · {attr_mix}",
                    gem.spirit_cost
                )
            }
            (Some(_), Some(_)) => {
                format!(
                    "{} Spirit · Swap/extra Spirit · {attr_mix}",
                    gem.spirit_cost
                )
            }
            _ => format!("{} Spirit · {attr_mix} ({stat_note})", gem.spirit_cost),
        }
    } else {
        format!("{attr_mix} · {stat_note}")
    }
}

fn select_diverse_options<'a>(mut scored: Vec<ScoredOption<'a>>) -> Vec<ScoredOption<'a>> {
    scored.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.gem.tier.cmp(&b.gem.tier))
            .then_with(|| a.gem.name.cmp(&b.gem.name))
    });
    let mut picked: Vec<ScoredOption<'a>> = Vec::new();
    for bucket in ["Combo", "Utility", "Empower", "Curse", "Mark", "Spirit"] {
        if let Some(pos) = scored.iter().position(|s| s.category == bucket) {
            picked.push(scored.remove(pos));
        }
    }
    let open = MAX_OPTIONS_PER_ACT - picked.len();
    picked.extend(scored.into_iter().take(open));
    picked.sort_by(|a, b| {
        a.gem
            .tier
            .cmp(&b.gem.tier)
            .then_with(|| a.gem.is_spirit.cmp(&b.gem.is_spirit))
            .then_with(|| b.score.total_cmp(&a.score))
            .then_with(|| a.gem.name.cmp(&b.gem.name))
    });
    picked
}

fn materialize_option(
    ms_name: &str,
    opt: ScoredOption<'_>,
    p: &BuildProfile,
    live_index: Option<&LiveSkillIndex>,
) -> SkillRoadmapOption {
    let g = opt.gem;
    let unparsed = g.cov_partial.saturating_add(g.cov_none);
    let pob_verified = unparsed == 0 && g.cov_full > 0;
    let live_equipped = live_index.is_some_and(|li| {
        li.active_levels
            .keys()
            .any(|k| k.eq_ignore_ascii_case(&g.id))
    });
    SkillRoadmapOption {
        id: format!("{ms_name}:opt:{}", g.id),
        gem_id: g.id.clone(),
        name: g.name.clone(),
        attr: g.attr.clone(),
        category: opt.category.to_string(),
        tier: g.tier,
        is_spirit: g.is_spirit,
        spirit_cost: g.spirit_cost,
        req_label: format_req_label(g, p),
        why: opt.reason,
        description: g.summary_sentence.clone(),
        pob_verified,
        unparsed_count: unparsed,
        live_equipped,
    }
}

/// Build act-gated optional skill suggestions ("in case you want them") derived from `data/poe2.db`.
pub(crate) fn build_optional_acts(
    base_spec: &BuildSpec,
    loaded_spec: &BuildSpec,
    stage_groups: &[(String, &MilestoneProfile, Vec<ResolvedGroup>)],
    current_ms: &str,
    live_index: Option<&LiveSkillIndex>,
    ctx: Option<&BuildOptionContext>,
    db: &IndexDb,
) -> Vec<SkillRoadmapOptionalAct> {
    let catalog = load_or_cache_optional_catalog(db);
    let profile = build_profile(base_spec, loaded_spec, stage_groups, ctx, &catalog);
    if profile.core_skill_names.is_empty() && profile.weapon_classes.is_empty() {
        return Vec::new();
    }

    let pick = |tiers: RangeInclusive<u32>| {
        let scored = catalog
            .gems
            .iter()
            .filter(|g| {
                tiers.contains(&g.tier)
                    && !profile.planned_keys.contains(&g.id.to_ascii_lowercase())
            })
            .filter_map(|g| score_candidate(g, &profile))
            .collect();
        select_diverse_options(scored)
    };

    let mut out = Vec::new();
    let mut prev_max_gem: u32 = 0;
    for (ms_name, ms_prof, _) in stage_groups {
        let max_gem = ms_prof.max_gem_level;
        let lo_tier = prev_max_gem.saturating_add(1);
        prev_max_gem = prev_max_gem.max(max_gem);
        let is_current = ms_name == current_ms;

        let mut picked = pick(lo_tier..=max_gem);
        let from_earlier = picked.is_empty() && is_current;
        if from_earlier {
            picked = pick(1..=max_gem);
        }
        if picked.is_empty() {
            continue;
        }
        let sub = if from_earlier {
            format!("Available ≤ T{max_gem} (earlier acts)")
        } else if lo_tier >= max_gem {
            format!("Gem T{max_gem}")
        } else {
            format!("Gems T{lo_tier}–T{max_gem}")
        };
        out.push(SkillRoadmapOptionalAct {
            milestone: ms_name.clone(),
            label: milestone_display_label(ms_name).to_string(),
            sub,
            max_gem_level: max_gem,
            is_current,
            from_earlier,
            options: picked
                .into_iter()
                .map(|o| materialize_option(ms_name, o, &profile, live_index))
                .collect(),
        });
    }
    out
}
