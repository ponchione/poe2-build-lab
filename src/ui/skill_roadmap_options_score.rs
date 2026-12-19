use std::collections::BTreeSet;

use super::skill_roadmap_options_catalog::{
    CatalogGem, contains_word, extract_elems, extract_mechs, has_cue,
};

pub(crate) struct BuildProfile {
    pub(crate) planned_keys: BTreeSet<String>,
    pub(crate) core_skill_names: Vec<String>,
    pub(crate) weapon_classes: BTreeSet<String>,
    pub(crate) has_shield: bool,
    pub(crate) is_attack: bool,
    pub(crate) is_spell: bool,
    pub(crate) is_melee: bool,
    pub(crate) is_repeatable_bow_spear: bool,
    pub(crate) is_minion: bool,
    pub(crate) is_shapeshift: bool,
    pub(crate) core_mechs: BTreeSet<&'static str>,
    pub(crate) core_elems: BTreeSet<&'static str>,
    pub(crate) uses_evasion: bool,
    pub(crate) uses_armour: bool,
    pub(crate) uses_es: bool,
    pub(crate) primary_attr: &'static str,
    pub(crate) str_val: f64,
    pub(crate) dex_val: f64,
    pub(crate) int_val: f64,
    pub(crate) spirit_total: Option<u32>,
    pub(crate) spirit_unreserved: Option<u32>,
}

pub(crate) struct ScoredOption<'a> {
    pub(crate) gem: &'a CatalogGem,
    pub(crate) score: f64,
    pub(crate) category: &'static str,
    pub(crate) reason: String,
}

fn has_any_ele(p: &BuildProfile) -> bool {
    ["fire", "cold", "lightning"]
        .iter()
        .any(|e| p.core_elems.contains(e))
}

fn is_candidate_eligible(gem: &CatalogGem, p: &BuildProfile) -> bool {
    let st = &gem.skill_types;
    let b = &gem.blob_lower;
    let needs_sword = b.contains("buried blades")
        && !p.weapon_classes.contains("One Hand Sword")
        && !p.weapon_classes.contains("Two Hand Sword");
    let needs_charges = b.contains("your active charges")
        && !p.core_mechs.contains("frenzy")
        && !p.core_mechs.contains("power")
        && !p.core_mechs.contains("endurance");
    let needs_cc = b.contains("freeze, electrocute or pin")
        && !p.core_mechs.contains("freeze")
        && !p.core_mechs.contains("shock")
        && !p.core_mechs.contains("pin");
    let needs_bow_spear = b.contains("bow or spear")
        && !p.weapon_classes.contains("Bow")
        && !p.weapon_classes.contains("Spear");
    let rejected = gem.tier == 0
        || (!gem.weapon_types.is_empty() && gem.weapon_types.is_disjoint(&p.weapon_classes))
        || (st.contains("ShieldSkill") && !p.has_shield)
        || (st.contains("Shapeshift") && !p.is_shapeshift)
        || (p.is_spell
            && !p.is_attack
            && (gem.gem_type == "attack" || st.contains("Attack") || st.contains("Herald")))
        || (contains_word(b, "darkness") && !p.core_mechs.contains("darkness"))
        || ((contains_word(b, "parry") || contains_word(b, "parried"))
            && !p.core_mechs.contains("parry")
            && !p.has_shield)
        || ((contains_word(b, "impale") || contains_word(b, "impales"))
            && !p.core_mechs.contains("impale"))
        || (b.contains("traps and grenades") && !p.core_mechs.contains("grenade"))
        || ((b.contains("melee attack") || b.contains("melee weapon")) && !p.is_melee)
        || needs_sword
        || (b.contains("fire spells") && !(p.is_spell && p.core_elems.contains("fire")))
        || ((b.contains("non-channelling spells")
            || b.contains("socketed spells")
            || b.contains("your spells"))
            && !p.is_spell)
        || (b.contains("casting a spell")
            && b.contains("physical attack")
            && !(p.is_attack && p.is_spell))
        || (b.contains("your rage") && !p.core_mechs.contains("rage"))
        || needs_charges
        || needs_cc
        || needs_bow_spear
        || ((b.contains("freeze, shock, or ignite") || b.contains("freeze, shock or ignite"))
            && !has_any_ele(p))
        || (gem.gem_type == "totem" && !p.core_mechs.contains("totem"));
    if rejected {
        return false;
    }
    if (gem.gem_type == "minion" || st.contains("Minion")) && !p.is_minion {
        let ok_buff = (b.contains("fire spells") && p.is_spell)
            || (b.contains("bow or spear")
                && (p.weapon_classes.contains("Bow") || p.weapon_classes.contains("Spear")))
            || (gem.is_spirit && has_cue(b, "poison") && p.core_mechs.contains("poison"));
        if !ok_buff {
            return false;
        }
    }
    !(b.contains("companion") && !b.contains("bow or spear") && !p.is_minion)
}

fn score_curse_mark_empower(
    gem: &CatalogGem,
    p: &BuildProfile,
    g_elems: &BTreeSet<&'static str>,
) -> Option<(f64, &'static str, String)> {
    let st = &gem.skill_types;
    let b = &gem.blob_lower;
    if st.contains("AppliesCurse") {
        let hit = if b.contains("chaos resistance")
            && (p.core_elems.contains("chaos") || p.core_mechs.contains("poison"))
        {
            Some((11.0, "Lowers enemy Chaos Resistance"))
        } else if b.contains("elemental resistance") && has_any_ele(p) {
            Some((11.0, "Lowers enemy Elemental Resistances"))
        } else if b.contains("armour")
            && p.core_elems.contains("physical")
            && !p.core_mechs.contains("poison")
        {
            Some((9.0, "Lowers enemy Armour for Physical hits"))
        } else if gem.name == "Temporal Chains" || gem.name == "Enfeeble" {
            Some((5.5, "Defensive safety curse"))
        } else {
            None
        };
        return hit.map(|(s, r)| (s, "Curse", r.into()));
    }
    if gem.gem_type == "mark" || st.contains("Mark") {
        let hit = if has_cue(b, "electrocute") && p.core_elems.contains("lightning") {
            Some((10.5, "Shock / Electrocute mark"))
        } else if has_cue(b, "frozen") && p.core_elems.contains("cold") {
            Some((10.0, "Freeze payoff mark"))
        } else if b.contains("blood loss") && p.core_mechs.contains("bleed") {
            Some((9.5, "Bleed & Heavy Stun mark"))
        } else if gem.name == "Sniper's Mark" && p.is_attack {
            Some((7.5, "Crit bonus & Frenzy Charge mark"))
        } else {
            None
        };
        return hit.map(|(s, r)| (s, "Mark", r.into()));
    }
    if st.contains("EmpowersOtherSkill") {
        let off_ele = g_elems
            .iter()
            .any(|&e| matches!(e, "fire" | "cold" | "lightning") && !p.core_elems.contains(e));
        let hit = if b.contains("repeatable") && p.is_repeatable_bow_spear && !off_ele {
            Some((11.5, "Empowers Repeatable Bow/Spear attacks"))
        } else if p.is_melee && b.contains("melee") && !off_ele {
            Some((10.5, "Empowers Melee attacks"))
        } else if p.is_spell && !off_ele && !g_elems.is_disjoint(&p.core_elems) {
            Some((9.5, "Empowers matching Spells"))
        } else if b.contains("chaos damage dealt")
            && (p.core_elems.contains("chaos") || p.core_mechs.contains("poison"))
        {
            Some((8.5, "Links enemies to share Chaos damage"))
        } else if gem.weapon_types.contains("Crossbow") && p.weapon_classes.contains("Crossbow") {
            Some((10.0, "Reloads & empowers Crossbow clips"))
        } else {
            None
        };
        return hit.map(|(s, r)| (s, "Empower", r.into()));
    }
    None
}

fn score_spirit_gem(gem: &CatalogGem, p: &BuildProfile) -> Option<(f64, &'static str, String)> {
    let b = &gem.blob_lower;
    if gem.skill_types.contains("Herald") {
        let hit = if has_cue(b, "poison") && p.core_mechs.contains("poison") {
            Some((12.5, "Spreads Poison on kill"))
        } else if has_cue(b, "shocked") && p.core_elems.contains("lightning") {
            Some((11.5, "Lightning explosions from Shocked kills"))
        } else if has_cue(b, "shattering") && p.core_elems.contains("cold") {
            Some((11.5, "Cold shatter clear explosions"))
        } else if has_cue(b, "overkill") && (p.core_elems.contains("fire") || p.is_melee) {
            Some((9.5, "Overkill Ignite clear explosions"))
        } else if has_cue(b, "bleeding") && p.core_mechs.contains("bleed") {
            Some((11.0, "Bleeding explosions on kill"))
        } else {
            None
        };
        return hit.map(|(s, r)| (s, "Spirit", r.into()));
    }
    let has_proj_wpn = p.weapon_classes.contains("Bow")
        || p.weapon_classes.contains("Spear")
        || p.weapon_classes.contains("Crossbow");
    let has_bow_spear = p.weapon_classes.contains("Bow") || p.weapon_classes.contains("Spear");
    let hit = match gem.name.as_str() {
        "Wind Dancer" if p.uses_evasion => Some((10.5, "Evasion stages + knockback when hit")),
        "Ghost Dance" if p.uses_evasion && p.uses_es => {
            Some((9.0, "Evasion-to-ES recovery shrouds"))
        }
        "Convalescence" if p.uses_es => Some((9.5, "On-demand Energy Shield recharge")),
        "Scavenged Plating" | "Iron Ward" if p.uses_armour => {
            Some((9.5, "Armour defensive Spirit aura"))
        }
        "Attrition" if p.is_attack => Some((8.0, "Ramps boss Hit damage + Culling Strike")),
        "Projected Mirage" if has_proj_wpn => {
            Some((10.5, "Dodge roll triggers a Projectile Mirage"))
        }
        "Rhoa Mount" if has_bow_spear => Some((9.5, "Mounted Bow/Spear mobility while attacking")),
        "Raging Spirits" | "Spirits of Solerai" if p.is_spell && p.core_elems.contains("fire") => {
            Some((9.5, "Fire Spells summon companion spirits"))
        }
        "Archmage" if p.is_spell && p.core_elems.contains("lightning") => {
            Some((10.0, "Scales Spell damage with max Mana"))
        }
        "Alchemist's Boon" if p.primary_attr == "dex" => {
            Some((6.5, "Passive flask charges & stronger flasks"))
        }
        "Time of Need" if p.primary_attr == "str" => {
            Some((6.5, "Periodic heal & curse/ailment cleanse"))
        }
        _ => None,
    };
    hit.map(|(s, r)| (s, "Spirit", r.into()))
}

fn score_shared_mech(gem: &CatalogGem, p: &BuildProfile) -> Option<(f64, &'static str, String)> {
    let g_mechs = extract_mechs(gem);
    const PRIORITY: &[(&str, &str)] = &[
        ("poison", "Poison combo"),
        ("bleed", "Bleed combo"),
        ("armour_break", "Armour Break combo"),
        ("stun", "Heavy Stun combo"),
        ("ignite", "Ignite combo"),
        ("freeze", "Freeze / Chill combo"),
        ("shock", "Shock / Electrocute combo"),
        ("infusion", "Infusion combo"),
        ("corpse", "Corpse combo"),
    ];
    for &(mech, label) in PRIORITY {
        if !g_mechs.contains(mech) || !p.core_mechs.contains(mech) {
            continue;
        }
        let off_primary_ele = !gem.is_spirit
            && matches!(mech, "ignite" | "freeze" | "shock")
            && ((gem.tags.contains("lightning") && !p.core_elems.contains("lightning"))
                || (gem.tags.contains("cold") && !p.core_elems.contains("cold"))
                || (gem.tags.contains("fire") && !p.core_elems.contains("fire")))
            && !gem.tags.contains("payoff");
        if off_primary_ele {
            continue;
        }
        let sc = if gem.is_spirit && gem.skill_types.contains("Minion") && !p.is_minion {
            8.0
        } else {
            12.0
        };
        let cat = if gem.is_spirit { "Spirit" } else { "Combo" };
        let why = if gem.skill_types.contains("Herald") {
            format!("Herald {label}")
        } else {
            label.to_string()
        };
        return Some((sc, cat, why));
    }
    if has_cue(&gem.blob_lower, "wither")
        && (p.core_elems.contains("chaos") || p.core_mechs.contains("poison"))
    {
        let cat = if gem.is_spirit { "Spirit" } else { "Utility" };
        return Some((
            10.0,
            cat,
            "Applies Wither for Chaos / Poison scaling".into(),
        ));
    }
    None
}

fn title_case(s: &str) -> String {
    s.split_whitespace()
        .filter_map(|w| {
            let mut ch = w.chars();
            ch.next()
                .map(|c| format!("{}{}", c.to_ascii_uppercase(), ch.as_str()))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn score_candidate<'a>(
    gem: &'a CatalogGem,
    p: &BuildProfile,
) -> Option<ScoredOption<'a>> {
    if !is_candidate_eligible(gem, p) {
        return None;
    }
    let st = &gem.skill_types;
    let b = &gem.blob_lower;
    let g_elems = extract_elems(gem);
    let is_curse = st.contains("AppliesCurse");
    let is_mark = gem.gem_type == "mark" || st.contains("Mark");
    let is_empower = st.contains("EmpowersOtherSkill");
    let is_mobility = st.contains("Jumping")
        || st.contains("Travel")
        || st.contains("Movement")
        || st.contains("DodgeReplacement");
    let is_pure_spell_on_attack = p.is_attack
        && !p.is_spell
        && !gem.is_spirit
        && st.contains("Spell")
        && !is_curse
        && !is_mark
        && !is_empower;

    let mut matched = p
        .core_skill_names
        .iter()
        .find(|n| b.contains(n.as_str()))
        .map(|core_name| {
            (
                14.0,
                if gem.is_spirit { "Spirit" } else { "Combo" },
                format!("Direct combo with {}", title_case(core_name)),
            )
        });

    if matched.is_none() && is_pure_spell_on_attack {
        matched = if has_cue(b, "poison") && b.contains("spread") && p.core_mechs.contains("poison")
        {
            Some((9.0, "Combo", "Spreads Poison on kill".into()))
        } else if b.contains("exposure") && has_any_ele(p) {
            Some((8.5, "Utility", "Applies Elemental Exposure".into()))
        } else if st.contains("Wall")
            && p.core_elems.contains("fire")
            && (b.contains("projectile") || b.contains("fire"))
        {
            Some((8.5, "Combo", "Adds Fire damage to projectiles".into()))
        } else {
            return None;
        };
    }

    if matched.is_none() {
        matched = score_curse_mark_empower(gem, p, &g_elems);
    }
    if matched.is_none() && is_mobility {
        if !gem.weapon_types.is_empty() && !gem.weapon_types.is_disjoint(&p.weapon_classes) {
            matched = Some((10.5, "Utility", "Weapon mobility & escape skill".into()));
        } else if st.contains("DodgeReplacement") {
            matched = Some((8.0, "Spirit", "Replaces dodge roll with teleport".into()));
        }
    }
    if matched.is_none() {
        matched = score_shared_mech(gem, p);
    }
    if matched.is_none() && gem.is_spirit {
        matched = score_spirit_gem(gem, p);
    }
    if matched.is_none() && !gem.is_spirit {
        let off_ele = g_elems.iter().any(|&e| {
            matches!(e, "fire" | "cold" | "lightning" | "chaos") && !p.core_elems.contains(e)
        });
        let same_wpn =
            !gem.weapon_types.is_empty() && !gem.weapon_types.is_disjoint(&p.weapon_classes);
        let shared_dmg = !g_elems.is_disjoint(&p.core_elems)
            || (g_elems.is_empty() && p.core_elems.contains("physical"));
        if same_wpn && !off_ele && shared_dmg {
            matched = Some((8.5, "Combo", "Matching weapon & damage profile".into()));
        } else if p.is_spell
            && gem.weapon_types.is_empty()
            && st.contains("Spell")
            && !off_ele
            && !g_elems.is_disjoint(&p.core_elems)
            && (gem.tags.contains("duration") || gem.tags.contains("orb") || st.contains("Wall"))
        {
            matched = Some((8.0, "Combo", "Matching Spell DoT / utility".into()));
        }
    }

    let (mut score, category, reason) = matched?;
    if score < 5.5 {
        return None;
    }
    if !gem.weapon_types.is_empty() && !gem.weapon_types.is_disjoint(&p.weapon_classes) {
        score += 1.0;
    }
    let attr_match = match p.primary_attr {
        "str" => gem.req_str > 0.0,
        "dex" => gem.req_dex > 0.0,
        "int" => gem.req_int > 0.0,
        _ => true,
    };
    if attr_match {
        score += 1.25;
    }
    if gem.is_spirit
        && gem.spirit_cost > 0
        && p.spirit_unreserved.is_some_and(|u| u >= gem.spirit_cost)
    {
        score += 0.5;
    }
    Some(ScoredOption {
        gem,
        score,
        category,
        reason,
    })
}
