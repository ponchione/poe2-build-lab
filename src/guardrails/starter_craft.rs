use std::cmp::Reverse;
use std::collections::BTreeSet;

use anyhow::Result;

use crate::buildspec::{BuildSpec, ItemSpec};

use super::profiles::{StarterGearMilestoneTemplate, StarterGearProfileFile};
use super::starter_catalog::{DbBaseEntry, StarterGearCatalog};
use super::types::parse_raw_item_header;

pub(crate) fn select_starter_base<'a>(
    orig_item: &ItemSpec,
    slot: &str,
    item_level: u32,
    catalog: &'a StarterGearCatalog,
) -> Result<&'a DbBaseEntry> {
    let (_rarity, _title, orig_base_name) = parse_raw_item_header(&orig_item.raw);
    let orig_base = orig_base_name
        .as_deref()
        .and_then(|bn| catalog.find_base_by_name(bn));

    let target_type = orig_base
        .map(|b| b.item_type.as_str())
        .unwrap_or_else(|| default_base_type_for_slot(slot));
    let target_sub = orig_base.and_then(|b| b.sub_type.as_deref());

    let has_clean_same_sub = catalog
        .bases_of_type(target_type)
        .any(|b| b.is_clean && b.sub_type.as_deref() == target_sub && b.req_level <= item_level);

    if let Some(ob) = orig_base
        && ob.is_selectable
        && ob.req_level <= item_level
        && (ob.unparsed_implicit_count == 0 || !has_clean_same_sub)
    {
        return Ok(ob);
    }

    if let Some(best) = catalog.bases_of_type(target_type).max_by_key(|b| {
        let same_sub = b.sub_type.as_deref() == target_sub;
        let within_lvl = b.req_level <= item_level;
        let tier: u8 = match (within_lvl, same_sub, b.is_clean, b.is_selectable) {
            (true, true, true, _) => 5,
            (true, true, false, true) => 4,
            (true, false, true, _) => 3,
            (true, false, false, true) => 2,
            (false, _, _, true) => 1,
            _ => 0,
        };
        let lvl_key = if tier >= 2 {
            i64::from(b.req_level)
        } else {
            -i64::from(b.req_level)
        };
        let unparsed_key = if tier == 4 || tier == 2 {
            Reverse(b.unparsed_implicit_count)
        } else {
            Reverse(0)
        };
        (tier, lvl_key, unparsed_key, Reverse(b.name.as_str()))
    }) {
        return Ok(best);
    }
    if let Some(ob) = orig_base {
        return Ok(ob);
    }

    anyhow::bail!("could not find any PoE 2 base item in data/poe2.db for slot '{slot}'")
}

pub(crate) fn default_base_type_for_slot(slot: &str) -> &'static str {
    match slot {
        "Helmet" => "Helmet",
        "Body Armour" => "Body Armour",
        "Gloves" => "Gloves",
        "Boots" => "Boots",
        "Amulet" => "Amulet",
        "Ring 1" | "Ring 2" | "Ring 3" => "Ring",
        "Belt" => "Belt",
        "Weapon 1" | "Weapon 1 Swap" | "Weapon 1 Set 3" => "One Hand Sword",
        "Weapon 2" | "Weapon 2 Swap" | "Weapon 2 Set 3" => "Shield",
        "Arm 1" | "Arm 2" | "Leg 1" | "Leg 2" => "Transcendent Limb",
        "Prospero's Coin 1" | "Prospero's Coin 2" => "Prospero's Coin",
        _ => "Ring",
    }
}

pub(crate) fn craft_deterministic_rare(
    slot: &str,
    slot_idx: usize,
    base: &DbBaseEntry,
    spec: &BuildSpec,
    template: &StarterGearMilestoneTemplate,
    starter_profiles: &StarterGearProfileFile,
    catalog: &StarterGearCatalog,
) -> (String, Vec<String>, Vec<String>) {
    let mut candidate_groups: Vec<String> = Vec::new();
    let mut seen_groups: BTreeSet<String> = BTreeSet::new();

    if base.item_type == "Boots"
        && !spec
            .starter_gear
            .priorities
            .iter()
            .any(|p| p.to_ascii_lowercase().contains("movement"))
    {
        seen_groups.insert("MovementVelocity".to_string());
        candidate_groups.push("MovementVelocity".to_string());
    }

    for prio in &spec.starter_gear.priorities {
        let mut expanded = expand_priority_groups(prio, starter_profiles);
        rotate_groups_for_slot(&mut expanded, slot_idx, &spec.character.class);
        for g in expanded {
            if seen_groups.insert(g.clone()) {
                candidate_groups.push(g);
            }
        }
    }

    let fallback_key = fallback_category_for_base(base);
    if let Some(fallbacks) = starter_profiles.slot_fallback_groups.get(fallback_key) {
        let mut fb = fallbacks.clone();
        rotate_groups_for_slot(&mut fb, slot_idx, &spec.character.class);
        for g in fb {
            if seen_groups.insert(g.clone()) {
                candidate_groups.push(g);
            }
        }
    }

    let max_prefixes = template.max_prefixes.min(3);
    let max_suffixes = template.max_suffixes.min(3);
    let mut prefix_count = 0usize;
    let mut suffix_count = 0usize;
    let mut picked_groups: BTreeSet<String> = BTreeSet::new();
    let mut mod_ids: Vec<String> = Vec::new();
    let mut mod_lines: Vec<String> = Vec::new();

    for group in &candidate_groups {
        if mod_ids.len() >= template.affix_count {
            break;
        }
        if picked_groups.contains(group) {
            continue;
        }
        let Some(group_mods) = catalog.mods_for_group(group) else {
            continue;
        };

        let allow_prefix = prefix_count < max_prefixes;
        let allow_suffix = suffix_count < max_suffixes;
        let eligible: Vec<_> = group_mods
            .iter()
            .filter(|m| m.level <= template.item_level && m.spawn_weight(&base.tags) > 0)
            .filter(|m| {
                if m.is_prefix {
                    allow_prefix
                } else {
                    allow_suffix
                }
            })
            .collect();
        if eligible.is_empty() {
            continue;
        }

        let tier_idx = eligible
            .len()
            .saturating_sub(1 + template.tier_offset_from_top);
        let chosen = eligible[tier_idx];

        picked_groups.insert(group.clone());
        if chosen.is_prefix {
            prefix_count += 1;
        } else {
            suffix_count += 1;
        }
        mod_ids.push(chosen.id.clone());
        for line in &chosen.lines {
            mod_lines.push(roll_mod_line(line, template.roll_fraction));
        }
    }

    let mut rolled_implicits: Vec<String> = Vec::new();
    for imp in &base.implicit_lines {
        if imp.contains("{variant:") {
            continue;
        }
        if base.item_type == "Belt" && is_ranged_charm_slot_implicit(imp) {
            let slots = template.max_charms.clamp(1, 3);
            if slots == 1 {
                rolled_implicits.push("Has 1 Charm Slot".to_string());
            } else {
                rolled_implicits.push(format!("Has {slots} Charm Slots"));
            }
        } else {
            rolled_implicits.push(roll_mod_line(imp, template.roll_fraction));
        }
    }

    let title = format!("Starter {}", slot.replace(' ', ""));
    let mut raw = String::new();
    raw.push_str("Rarity: RARE\n");
    raw.push_str(&title);
    raw.push('\n');
    raw.push_str(&base.name);
    raw.push('\n');
    if template.quality > 0 && supports_quality(&base.item_type) {
        raw.push_str(&format!("Quality: {}\n", template.quality));
    }
    raw.push_str(&format!("Item Level: {}\n", template.item_level));
    raw.push_str(&format!("Implicits: {}\n", rolled_implicits.len()));
    for imp in &rolled_implicits {
        raw.push_str(imp);
        raw.push('\n');
    }
    for line in &mod_lines {
        raw.push_str(line);
        raw.push('\n');
    }

    (raw, mod_ids, mod_lines)
}

pub(crate) fn supports_quality(item_type: &str) -> bool {
    !matches!(
        item_type,
        "Amulet"
            | "Ring"
            | "Belt"
            | "Quiver"
            | "Jewel"
            | "Charm"
            | "Transcendent Limb"
            | "Prospero's Coin"
    )
}

fn expand_priority_groups(
    priority: &str,
    starter_profiles: &StarterGearProfileFile,
) -> Vec<String> {
    let key = priority.trim().to_ascii_lowercase();
    if let Some(groups) = starter_profiles.priority_mappings.get(&key) {
        return groups.clone();
    }
    let mut matched = Vec::new();
    for (k, groups) in &starter_profiles.priority_mappings {
        if key.contains(k.as_str()) || k.contains(key.as_str()) {
            matched.extend(groups.iter().cloned());
        }
    }
    matched
}

fn rotate_triple(groups: &mut [String], targets: [&str; 3], shift: usize) {
    let positions: Vec<usize> = groups
        .iter()
        .enumerate()
        .filter(|(_, g)| targets.contains(&g.as_str()))
        .map(|(i, _)| i)
        .collect();
    if positions.len() == 3 {
        let shift = shift % 3;
        let orig = [
            groups[positions[0]].clone(),
            groups[positions[1]].clone(),
            groups[positions[2]].clone(),
        ];
        for k in 0..3 {
            groups[positions[k]] = orig[(k + shift) % 3].clone();
        }
    }
}

fn rotate_groups_for_slot(groups: &mut [String], slot_idx: usize, class_name: &str) {
    rotate_triple(
        groups,
        ["FireResistance", "ColdResistance", "LightningResistance"],
        slot_idx,
    );
    let class_bias = match class_name.to_ascii_lowercase().as_str() {
        "warrior" | "duelist" | "druid" => 0,
        "ranger" | "huntress" | "mercenary" => 1,
        _ => 2,
    };
    rotate_triple(
        groups,
        ["Strength", "Dexterity", "Intelligence"],
        slot_idx + class_bias,
    );
}

fn is_ranged_charm_slot_implicit(imp: &str) -> bool {
    imp.contains("Charm Slot") && imp.contains('(') && imp.contains('-')
}

fn fallback_category_for_base(base: &DbBaseEntry) -> &'static str {
    match (base.item_type.as_str(), base.sub_type.as_deref()) {
        ("Staff", Some("Warstaff")) => "weapon_attack",
        ("Wand" | "Staff", _) => "weapon_spell",
        ("Sceptre", _) => "weapon_sceptre",
        ("Trap", _) => "weapon_trap",
        ("Focus", _) => "offhand_focus",
        ("Quiver", _) => "offhand_quiver",
        ("Shield", _) => "offhand_shield",
        ("Boots", _) => "boots",
        ("Helmet" | "Body Armour" | "Gloves", _) => "armour",
        ("Amulet" | "Ring" | "Belt", _) => "jewellery",
        _ if base.tags.contains("weapon") => "weapon_attack",
        _ => "armour",
    }
}

/// Deterministically rolls every `(min-max)` range inside a `ModItem.lua` stat line using
/// `roll_fraction` (`0.0..=1.0`, default `0.5` midpoint).
pub fn roll_mod_line(line: &str, roll_fraction: f64) -> String {
    let frac = roll_fraction.clamp(0.0, 1.0);
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'('
            && let Some(rel_end) = line[i + 1..].find(')')
        {
            let inner = &line[i + 1..i + 1 + rel_end];
            if let Some(rolled) = try_roll_range_expr(inner, frac) {
                out.push_str(&rolled);
                i += rel_end + 2;
                continue;
            }
        }
        let ch = line[i..].chars().next().expect("valid UTF-8 char");
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

fn try_roll_range_expr(inner: &str, frac: f64) -> Option<String> {
    let dash_pos = inner.find('-')?;
    if dash_pos == 0 {
        return None;
    }
    let left = inner[..dash_pos].trim();
    let right = inner[dash_pos + 1..].trim();
    let min_v: f64 = left.parse().ok()?;
    let max_v: f64 = right.parse().ok()?;
    let val = min_v + (max_v - min_v) * frac;

    let decimals = decimal_places(left).max(decimal_places(right));
    if decimals == 0 {
        Some(format!("{}", val.floor() as i64))
    } else {
        let factor = 10_f64.powi(decimals as i32);
        let rounded = (val * factor).round() / factor;
        let formatted = format!("{rounded:.prec$}", prec = decimals);
        Some(trim_trailing_decimal_zeros(&formatted))
    }
}

fn decimal_places(s: &str) -> usize {
    match s.find('.') {
        Some(idx) => s.len().saturating_sub(idx + 1),
        None => 0,
    }
}

fn trim_trailing_decimal_zeros(s: &str) -> String {
    if !s.contains('.') {
        return s.to_string();
    }
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    trimmed.to_string()
}
