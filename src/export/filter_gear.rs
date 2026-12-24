use std::collections::{BTreeMap, BTreeSet};

use super::filter::{FilterPlan, FilterStrictness};
use super::filter_catalog::filter_class;
use super::filter_style::{self as style, GearGroup, RuleSet, any_of, candidate, magic_candidate};
use super::filter_syntax::{ONE_SOCKET_CLASSES, SOCKETLESS_CLASSES, TWO_SOCKET_CLASSES};

/// How many area levels past the character's level its measured upgrades stay trusted.
const MEASURED_AREA_LEVELS: u8 = 8;
const CRAFT_ITEM_LEVEL: u8 = 78;
const ARMOUR_TYPES: [&str; 4] = ["Body Armour", "Boots", "Gloves", "Helmet"];

type BasesByLevel<'a> = BTreeMap<Option<u8>, BTreeSet<&'a str>>;

/// Equipment, flasks, and charms. Returns how many bases stand out for this build.
pub(super) fn append_equipment(rules: &mut RuleSet, plan: &FilterPlan<'_>) -> usize {
    let gear: Vec<&str> = [TWO_SOCKET_CLASSES, ONE_SOCKET_CLASSES, SOCKETLESS_CLASSES].concat();
    let gear = any_of("Class", gear);
    let first_map = plan.tiers.client.first_map_area_level;
    let in_maps = format!("AreaLevel >= {first_map}");
    let in_campaign = format!("AreaLevel < {first_map}");

    append_exceptional(rules, &gear);
    append_craft_bases(rules, plan);
    let mut standing_out = append_measured(rules, plan);

    let weapons = merge_kinds(
        plan,
        plan.weapons.iter().map(|(t, s)| (t.as_str(), s.as_deref())),
    );
    let armour = merge_kinds(
        plan,
        plan.archetypes
            .iter()
            .flat_map(|a| ARMOUR_TYPES.map(|slot| (slot, Some(a.as_str())))),
    );
    for (group, bases) in [(GearGroup::Weapons, &weapons), (GearGroup::Armour, &armour)] {
        let names: BTreeSet<&str> = bases.values().flatten().copied().collect();
        if names.is_empty() {
            continue;
        }
        rules.show(
            &format!("Rare {} of Your Type, Unidentified Tier 3+", group.label()),
            style::upgrade(group),
            &[
                "Rarity == Rare",
                &any_of("BaseType", &names),
                "UnidentifiedItemTier >= 3",
                &in_maps,
            ],
        );
        append_build_bases(rules, group, bases, &in_campaign);
        standing_out.extend(names.into_iter().map(str::to_string));
    }
    rules.show(
        "Any Rare Gear, Unidentified Tier 5",
        style::EXCEPTIONAL,
        &[
            "Rarity == Rare",
            &gear,
            "UnidentifiedItemTier >= 5",
            &in_maps,
        ],
    );
    rules.show(
        "Rare Jewellery",
        candidate(GearGroup::Jewellery),
        &[
            "Rarity == Rare",
            &any_of("Class", ["Amulets", "Belts", "Rings"]),
        ],
    );
    rules.show("Jewels", style::JEWEL, &[&any_of("Class", ["Jewels"])]);

    append_current_flasks(rules, plan, &in_campaign);
    let salvage = format!("{} \"Charms\" \"Life Flasks\" \"Mana Flasks\"", gear);
    for bonus in ["Quality >= 1", "Sockets >= 1"] {
        let mut when = vec!["Rarity <= Magic", &salvage, bonus];
        if plan.strictness == FilterStrictness::Strict {
            when.push(&in_campaign);
        }
        rules.show("Salvage for Scraps and Shards", style::SALVAGE, &when);
    }
    append_old_flasks(rules, plan);
    append_leftovers(rules, plan, &gear);
    standing_out.len()
}

fn merge_kinds<'a>(
    plan: &FilterPlan<'a>,
    kinds: impl Iterator<Item = (&'a str, Option<&'a str>)>,
) -> BasesByLevel<'a> {
    let mut out = BasesByLevel::new();
    for (item_type, sub_type) in kinds {
        for (level, names) in plan.outgrown_levels(item_type, sub_type, 2) {
            out.entry(level).or_default().extend(names);
        }
    }
    out
}

fn append_exceptional(rules: &mut RuleSet, gear: &str) {
    let title = "Extra Sockets or Quality Above 20%";
    for (classes, sockets) in [(TWO_SOCKET_CLASSES, 3), (ONE_SOCKET_CLASSES, 2)] {
        rules.show(
            title,
            style::EXCEPTIONAL,
            &[&any_of("Class", classes), &format!("Sockets >= {sockets}")],
        );
    }
    rules.show(title, style::EXCEPTIONAL, &[gear, "Quality >= 21"]);
}

/// Plain bases worth using currency on: the best measured base for each slot, bases of planned
/// uniques, and bases that can roll endgame modifiers.
fn append_craft_bases(rules: &mut RuleSet, plan: &FilterPlan<'_>) {
    let area = plan.measured_area();
    let mut show = |title: &str, bases: BTreeSet<&str>, extra: Option<&str>| {
        if !bases.is_empty() {
            let bases = any_of("BaseType", bases);
            let when: Vec<&str> = ["Rarity == Normal", &bases]
                .into_iter()
                .chain(extra)
                .collect();
            rules.show(title, style::CRAFT_BASE, &when);
        }
    };
    show(
        "Plain Bases to Craft On",
        plan.gear_targets
            .iter()
            .filter(|t| t.upgrade)
            .map(|t| t.base.name.as_str())
            .collect(),
        area.as_deref(),
    );
    show(
        "Plain Bases of Uniques in Your Plan",
        plan.uniques.iter().map(String::as_str).collect(),
        None,
    );
    let kinds = plan.weapons.iter().map(|(t, s)| (t.as_str(), s.as_deref()));
    let endgame = merge_kinds(plan, kinds).remove(&None).unwrap_or_default();
    show(
        "Plain Bases to Craft On",
        endgame,
        Some(&format!("ItemLevel >= {CRAFT_ITEM_LEVEL}")),
    );
}

/// Bases that beat what the character wears. Returns their names.
fn append_measured(rules: &mut RuleSet, plan: &FilterPlan<'_>) -> BTreeSet<String> {
    let area = plan.measured_area();
    let mut found: BTreeMap<GearGroup, BTreeMap<&str, bool>> = BTreeMap::new();
    for target in plan.gear_targets {
        let group = match target.slot.as_str() {
            s if s.starts_with("Weapon") => GearGroup::Weapons,
            "Amulet" | "Belt" => GearGroup::Jewellery,
            s if s.starts_with("Ring") => GearGroup::Jewellery,
            _ => GearGroup::Armour,
        };
        for pickup in &target.pickups {
            *found
                .entry(group)
                .or_default()
                .entry(pickup.name.as_str())
                .or_default() |= pickup.magic;
        }
    }
    for group in GearGroup::ALL {
        let Some(bases) = found.get(&group) else {
            continue;
        };
        let magic: Vec<&str> = bases.iter().filter(|(_, m)| **m).map(|(b, _)| *b).collect();
        for (rarity, look, names) in [
            (
                "Rare",
                style::upgrade(group),
                bases.keys().copied().collect(),
            ),
            ("Magic", magic_candidate(group), magic),
        ] {
            if names.is_empty() {
                continue;
            }
            let (rule, names) = (format!("Rarity == {rarity}"), any_of("BaseType", names));
            let when: Vec<&str> = [rule.as_str(), &names]
                .into_iter()
                .chain(area.as_deref())
                .collect();
            rules.show(
                &format!("{rarity} {} That Beat Yours", group.label()),
                look,
                &when,
            );
        }
    }
    found
        .into_values()
        .flat_map(BTreeMap::into_keys)
        .map(str::to_string)
        .collect()
}

fn append_build_bases(
    rules: &mut RuleSet,
    group: GearGroup,
    bases: &BasesByLevel<'_>,
    in_campaign: &str,
) {
    for (outgrown, names) in bases {
        let names = any_of("BaseType", names);
        let area = outgrown.map(|level| format!("AreaLevel < {level}"));
        let when: Vec<&str> = ["Rarity == Rare", &names]
            .into_iter()
            .chain(area.as_deref())
            .collect();
        let label = group.label();
        rules.show(
            &format!("Rare {label} of Your Type"),
            candidate(group),
            &when,
        );
        if group == GearGroup::Weapons {
            let area = area.as_deref().unwrap_or(in_campaign);
            rules.show(
                &format!("Magic {label} of Your Type"),
                magic_candidate(group),
                &["Rarity == Magic", &names, area],
            );
        }
    }
}

fn append_current_flasks(rules: &mut RuleSet, plan: &FilterPlan<'_>, in_campaign: &str) {
    for kind in ["Life", "Mana"] {
        for (outgrown, names) in plan.outgrown_levels("Flask", Some(kind), 1) {
            let area = outgrown.map(|level| format!("AreaLevel < {level}"));
            rules.show(
                "Flasks and Charms for the Area You Are In",
                style::FLASK,
                &[
                    &any_of("BaseType", names),
                    area.as_deref().unwrap_or(in_campaign),
                ],
            );
        }
    }
    rules.show(
        "Flasks and Charms for the Area You Are In",
        style::FLASK,
        &[&any_of("Class", ["Charms"]), in_campaign],
    );
}

fn append_old_flasks(rules: &mut RuleSet, plan: &FilterPlan<'_>) {
    let hides = plan.strictness != FilterStrictness::Relaxed;
    for kind in ["Life", "Mana"].into_iter().filter(|_| hides) {
        for (outgrown, names) in plan.outgrown_levels("Flask", Some(kind), 2) {
            if let Some(level) = outgrown {
                rules.hide(
                    "Outgrown Flasks",
                    &[
                        "Rarity <= Magic",
                        &any_of("BaseType", names),
                        "Quality 0",
                        &format!("AreaLevel >= {level}"),
                    ],
                );
            }
        }
    }
    rules.show(
        "Other Flasks and Charms",
        style::NORMAL,
        &[&any_of("Class", ["Charms", "Life Flasks", "Mana Flasks"])],
    );
}

/// Equipment no earlier rule wanted, hidden from the area level the strictness sets.
fn append_leftovers(rules: &mut RuleSet, plan: &FilterPlan<'_>, gear: &str) {
    let hidden = plan
        .strictness
        .hides_from(plan.tiers.client.first_map_area_level);
    for (rarity, hide_from, look) in [
        ("Rare", hidden.rare, style::RARE),
        ("Magic", hidden.magic, style::MAGIC),
        ("Normal", hidden.normal, style::NORMAL),
    ] {
        let rule = format!("Rarity == {rarity}");
        let title = format!("Other {rarity} Gear");
        if let Some(level) = hide_from {
            let area = format!("AreaLevel >= {level}");
            let mut when = vec![rule.as_str(), gear, &area];
            if rarity == "Rare" {
                when.push("UnidentifiedItemTier <= 2");
            }
            rules.hide(&format!("{title}, Area {level} and Up"), &when);
        }
        rules.show(&title, look, &[&rule, gear]);
    }
}

impl<'a> FilterPlan<'a> {
    fn outgrown_levels(
        &self,
        item_type: &str,
        sub_type: Option<&str>,
        better_bases: usize,
    ) -> BasesByLevel<'a> {
        let first_map = self.tiers.client.first_map_area_level;
        self.catalog
            .by_outgrown_level(item_type, sub_type, better_bases, first_map)
    }

    /// Limits measured upgrades to areas near the character's level, so an old filter stops
    /// praising bases the character has outgrown.
    fn measured_area(&self) -> Option<String> {
        (self.level < self.tiers.client.first_map_area_level)
            .then(|| format!("AreaLevel <= {}", self.level + MEASURED_AREA_LEVELS))
    }

    /// Item classes of the weapons and off-hands this build uses.
    pub(super) fn weapon_classes(&self) -> BTreeSet<&'static str> {
        self.weapons
            .iter()
            .filter_map(|(item_type, sub_type)| filter_class(item_type, sub_type.as_deref()))
            .collect()
    }
}
