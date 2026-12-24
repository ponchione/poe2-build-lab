use super::filter::FilterPlan;
use super::filter_style::{self as style, Look, RuleSet, any_of};

const GOLD_PILES: [(u32, Option<u8>); 4] = [
    (100, Some(16)),
    (250, Some(34)),
    (400, Some(64)),
    (650, None),
];
const KEY_CLASSES: [&str; 9] = [
    "Breachstones",
    "Expedition Logbook",
    "Expedition Logbooks",
    "Inscribed Ultimatum",
    "Map Fragments",
    "Omen",
    "Pinnacle Keys",
    "Trial Coins",
    "Vault Keys",
];
const LEAGUE_CLASSES: [&str; 6] = [
    "Coin",
    "Incubators",
    "Relics",
    "Sanctified Relics",
    "Tablet",
    "Wombgifts",
];

/// Everything worth money or progress that is not ordinary equipment. None of it is ever hidden.
pub(super) fn append_loot(rules: &mut RuleSet, plan: &FilterPlan<'_>) {
    append_uniques(rules, plan);
    append_items(rules, plan);
    append_gems(rules, plan);
    append_waystones(rules, plan);
}

fn append_uniques(rules: &mut RuleSet, plan: &FilterPlan<'_>) {
    let prices = &plan.tiers.unique_bases;
    for (title, look, bases) in [
        ("Uniques in Your Plan", style::PLANNED_UNIQUE, plan.uniques),
        (
            "Uniques Worth Half a Divine or More",
            style::TOP,
            &prices.top,
        ),
        (
            "Uniques Worth 20 Exalted or More",
            style::HIGH,
            &prices.high,
        ),
    ] {
        if !bases.is_empty() {
            rules.show(
                title,
                look,
                &["Rarity == Unique", &any_of("BaseType", bases)],
            );
        }
    }
    rules.show("Other Uniques", style::UNIQUE, &["Rarity == Unique"]);
}

fn append_items(rules: &mut RuleSet, plan: &FilterPlan<'_>) {
    let gold = any_of("BaseType", ["Gold"]);
    for (stack, max_area) in GOLD_PILES {
        let stack = format!("StackSize >= {stack}");
        let area = max_area.map(|level| format!("AreaLevel <= {level}"));
        let when: Vec<&str> = [gold.as_str(), &stack]
            .into_iter()
            .chain(area.as_deref())
            .collect();
        rules.show("Large Gold Piles", style::GOLD_PILE, &when);
    }
    rules.show("Gold", style::GOLD, &[&gold]);

    let prices = &plan.tiers.items;
    for (title, look, names) in [
        ("Items Worth Half a Divine or More", style::TOP, &prices.top),
        ("Items Worth 20 Exalted or More", style::HIGH, &prices.high),
        ("Items Worth 1 Exalted or More", style::MID, &prices.mid),
    ] {
        rules.show(title, look, &[&any_of("BaseType", names)]);
    }
    let by_class: [(&str, Look, &[&str]); 4] = [
        ("Keys, Omens and Map Fragments", style::KEY, &KEY_CLASSES),
        (
            "Relics, Tablets and League Items",
            style::LEAGUE,
            &LEAGUE_CLASSES,
        ),
        (
            "Quest Items",
            style::QUEST,
            &["Incursion Items", "Instance Local Items", "Quest Items"],
        ),
        (
            "Other Currency and Runes",
            style::CURRENCY,
            &["Augment", "Stackable Currency"],
        ),
    ];
    for (title, look, classes) in by_class {
        rules.show(title, look, &[&any_of("Class", classes)]);
    }
}

fn append_gems(rules: &mut RuleSet, plan: &FilterPlan<'_>) {
    let facts = &plan.tiers.client;
    let top_level = format!("GemLevel >= {}", facts.uncut_skill_gem_drop_levels.len());
    rules.show(
        "Highest Level Uncut Gems",
        style::TOP,
        &[
            "BaseType \"Uncut Skill Gem\" \"Uncut Spirit Gem\"",
            &top_level,
        ],
    );
    rules.show(
        "Uncut Spirit Gems and Cut Gems",
        style::GEM,
        &["BaseType \"Uncut Spirit Gem\""],
    );
    rules.show(
        "Uncut Spirit Gems and Cut Gems",
        style::GEM,
        &[&any_of("Class", ["Skill Gems", "Support Gems"])],
    );
    for (kind, drop_levels, better_gems) in [
        ("Uncut Skill Gem", &facts.uncut_skill_gem_drop_levels, 2),
        ("Uncut Support Gem", &facts.uncut_support_gem_drop_levels, 1),
    ] {
        let base = format!("BaseType \"{kind}\"");
        let mut last = None;
        for gem_level in 1..=drop_levels.len() {
            let outgrown = drop_levels.get(gem_level - 1 + better_gems).copied();
            if last == Some(outgrown) {
                continue;
            }
            last = Some(outgrown);
            let level = format!("GemLevel >= {gem_level}");
            let area = outgrown.map(|area| format!("AreaLevel < {area}"));
            let when: Vec<&str> = [base.as_str(), &level]
                .into_iter()
                .chain(area.as_deref())
                .collect();
            rules.show("Uncut Gems for the Area You Are In", style::GEM, &when);
        }
    }
    rules.show(
        "Outgrown Uncut Gems",
        style::OLD_GEM,
        &["BaseType \"Uncut Skill Gem\" \"Uncut Support Gem\""],
    );
}

/// Loud when a waystone's tier is at least the tier of the map it drops in.
fn append_waystones(rules: &mut RuleSet, plan: &FilterPlan<'_>) {
    let facts = &plan.tiers.client;
    let class = any_of("Class", ["Waystones"]);
    for tier in 1..facts.waystone_tiers - 1 {
        let area = facts.first_map_area_level + tier;
        rules.show(
            "Waystones at or Above Your Map's Tier",
            style::WAYSTONE,
            &[
                &class,
                &format!("WaystoneTier >= {tier}"),
                &format!("AreaLevel < {area}"),
            ],
        );
    }
    rules.show(
        "Waystones at or Above Your Map's Tier",
        style::WAYSTONE,
        &[
            &class,
            &format!("WaystoneTier >= {}", facts.waystone_tiers - 1),
        ],
    );
    rules.show("Lower Waystones", style::OLD_WAYSTONE, &[&class]);
}
