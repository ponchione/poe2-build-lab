/// A saved SQLite/FTS5 mechanic query executed live against `data/poe2.db`.
#[derive(Debug, Clone, Copy)]
pub struct SavedMechanicQuery {
    pub id: &'static str,
    pub label: &'static str,
    pub fts_expr: &'static str,
    pub match_terms: &'static [&'static str],
    pub aliases: &'static [&'static str],
    pub defensive_mechanic: bool,
}

const fn q(
    id: &'static str,
    label: &'static str,
    fts_expr: &'static str,
    match_terms: &'static [&'static str],
    aliases: &'static [&'static str],
) -> SavedMechanicQuery {
    SavedMechanicQuery {
        id,
        label,
        fts_expr,
        match_terms,
        aliases,
        defensive_mechanic: false,
    }
}

const fn q_def(
    id: &'static str,
    label: &'static str,
    fts_expr: &'static str,
    match_terms: &'static [&'static str],
    aliases: &'static [&'static str],
) -> SavedMechanicQuery {
    SavedMechanicQuery {
        defensive_mechanic: true,
        ..q(id, label, fts_expr, match_terms, aliases)
    }
}

pub(crate) const SAVED_MECHANIC_QUERIES: &[SavedMechanicQuery] = &[
    q(
        "armour-break",
        "Armour Break",
        "\"armour\" AND (\"break\" OR \"broken\" OR \"breaking\")",
        &[
            "break",
            "broken",
            "breaking",
            "armour break",
            "broken armour",
        ],
        &[
            "armour break",
            "broken armour",
            "break armour",
            "armor break",
        ],
    ),
    q(
        "bleed",
        "Bleed",
        "\"bleed\" OR \"bleeding\" OR \"blood loss\" OR \"incision\"",
        &["bleed", "blood loss", "incision", "aggravat"],
        &["bleeding", "blood loss", "aggravate bleed"],
    ),
    q(
        "poison",
        "Poison",
        "\"poison\" OR \"poisoned\" OR \"poisoning\"",
        &["poison"],
        &["poisoned", "poisoning"],
    ),
    q(
        "ignite",
        "Ignite",
        "\"ignite\" OR \"ignited\" OR \"igniting\" OR \"flammability\"",
        &["ignit", "flammability", "burn"],
        &["ignited", "igniting", "flammability", "burn", "burning"],
    ),
    q(
        "freeze",
        "Freeze",
        "\"freeze\" OR \"frozen\" OR \"freezing\" OR \"shatter\" OR \"shattering\"",
        &["freez", "frozen", "shatter"],
        &["frozen", "freezing", "shatter"],
    ),
    q(
        "shock",
        "Shock",
        "\"shock\" OR \"shocked\" OR \"shocking\"",
        &["shock"],
        &["shocked", "shocking"],
    ),
    q(
        "electrocute",
        "Electrocute",
        "\"electrocute\" OR \"electrocuted\" OR \"electrocuting\" OR \"electrocution\"",
        &["electrocut"],
        &["electrocuted", "electrocuting", "electrocution"],
    ),
    q(
        "pin",
        "Pin",
        "\"pin\" OR \"pinned\" OR \"pinning\"",
        &["pin", "pinned", "pinning"],
        &["pinned", "pinning"],
    ),
    q(
        "frenzy-charge",
        "Frenzy Charge",
        "\"frenzy\" AND (\"charge\" OR \"charges\")",
        &["frenzy charge"],
        &["frenzy", "frenzy charge", "frenzy charges"],
    ),
    q(
        "power-charge",
        "Power Charge",
        "\"power\" AND (\"charge\" OR \"charges\")",
        &["power charge"],
        &["power", "power charge", "power charges"],
    ),
    q(
        "endurance-charge",
        "Endurance Charge",
        "\"endurance\" AND (\"charge\" OR \"charges\")",
        &["endurance charge"],
        &["endurance", "endurance charge", "endurance charges"],
    ),
    q("rage", "Rage", "\"rage\"", &["rage"], &[]),
    q_def(
        "thorns",
        "Thorns",
        "\"thorns\"",
        &["thorns", "retaliat"],
        &["retaliate"],
    ),
    q(
        "curse",
        "Curse",
        "\"curse\" OR \"cursed\" OR \"curses\"",
        &["curse"],
        &["cursed", "curses", "hex"],
    ),
    q(
        "wither",
        "Wither",
        "\"wither\" OR \"withered\" OR \"withering\"",
        &["wither"],
        &["withered", "withering"],
    ),
    q("exposure", "Exposure", "\"exposure\"", &["exposure"], &[]),
    q(
        "stun",
        "Stun",
        "\"stun\" OR \"stunned\" OR \"stunning\"",
        &["stun"],
        &["heavy stun", "stunned", "stunning"],
    ),
    q(
        "critical",
        "Critical Hit",
        "\"critical\"",
        &["critical"],
        &["crit", "critical hit", "critical hits"],
    ),
    q(
        "remnant",
        "Remnant & Infusion",
        "\"remnant\" OR \"remnants\" OR \"infusion\"",
        &["remnant", "infusion"],
        &["remnants", "infusion", "infusions"],
    ),
    q(
        "minion",
        "Minion & Companion",
        "\"minion\" OR \"minions\" OR \"companion\" OR \"companions\"",
        &["minion", "companion", "offering"],
        &["minions", "companion", "companions"],
    ),
    q(
        "totem",
        "Totem",
        "\"totem\" OR \"totems\"",
        &["totem"],
        &["totems"],
    ),
    q("presence", "Presence", "\"presence\"", &["presence"], &[]),
    q_def(
        "block",
        "Block & Parry",
        "\"block\" OR \"blocking\" OR \"parry\" OR \"parried\"",
        &["block", "parr"],
        &["blocking", "parry", "parried"],
    ),
    q_def(
        "charm",
        "Charm",
        "\"charm\" OR \"charms\"",
        &["charm"],
        &["charms"],
    ),
    q(
        "blind",
        "Blind",
        "\"blind\" OR \"blinded\" OR \"blinding\"",
        &["blind"],
        &["blinded", "blinding"],
    ),
    q(
        "corpse",
        "Corpse",
        "\"corpse\" OR \"corpses\"",
        &["corpse"],
        &["corpses"],
    ),
    q(
        "stealth",
        "Stealth & Ambush",
        "\"stealth\" OR \"ambush\" OR \"ambushing\"",
        &["stealth", "ambush"],
        &["ambush", "ambushing"],
    ),
    q(
        "impale",
        "Impale",
        "\"impale\" OR \"impaled\" OR \"impaling\"",
        &["impal"],
        &["impaled", "impaling"],
    ),
    q_def(
        "weapon-set",
        "Weapon Set",
        "(\"weapon\" AND \"set\") OR (\"weapon\" AND \"swap\")",
        &["weapon set", "weapon swap"],
        &["weapon set", "weapon swap", "swap"],
    ),
    q_def(
        "deflection",
        "Deflection",
        "\"deflect\" OR \"deflection\" OR \"deflecting\" OR \"deflected\"",
        &["deflect"],
        &["deflect", "deflecting", "deflected"],
    ),
    q_def("ward", "Ward", "\"ward\"", &["ward"], &[]),
    q("glory", "Glory", "\"glory\"", &["glory"], &[]),
    q("combo", "Combo", "\"combo\"", &["combo"], &[]),
    q(
        "banner",
        "Banner",
        "\"banner\" OR \"banners\"",
        &["banner"],
        &["banners"],
    ),
    q(
        "shapeshift",
        "Shapeshift",
        "\"shapeshift\" OR \"shapeshifted\" OR \"shapeshifting\" OR \"bear\" OR \"wolf\" OR \"wyvern\"",
        &["shapeshift", "bear form", "wolf form", "wyvern form"],
        &["shapeshifted", "shapeshifting", "bear", "wolf", "wyvern"],
    ),
    q("darkness", "Darkness", "\"darkness\"", &["darkness"], &[]),
    q(
        "hazard",
        "Hazard",
        "\"hazard\" OR \"hazards\"",
        &["hazard"],
        &["hazards"],
    ),
    q_def(
        "recoup",
        "Recoup",
        "\"recoup\" OR \"recouped\" OR \"recouping\"",
        &["recoup"],
        &["recouped", "recouping"],
    ),
    q(
        "mark",
        "Mark",
        "\"mark\" OR \"marked\" OR \"marks\"",
        &["mark", "marked", "marks"],
        &["marked", "marks"],
    ),
    q(
        "command",
        "Command",
        "\"command\" AND (\"minion\" OR \"skill\" OR \"companion\")",
        &["command"],
        &["command skill", "minion command"],
    ),
];

/// Returns all built-in saved SQLite/FTS5 mechanic queries.
pub fn saved_mechanic_queries() -> &'static [SavedMechanicQuery] {
    SAVED_MECHANIC_QUERIES
}

/// Resolves a user-provided mechanic string against the saved queries by ID, label, or alias.
pub fn resolve_saved_mechanic(term: &str) -> Option<&'static SavedMechanicQuery> {
    let needle = normalize_mechanic_key(term);
    if needle.is_empty() {
        return None;
    }
    SAVED_MECHANIC_QUERIES.iter().find(|q| {
        normalize_mechanic_key(q.id) == needle
            || normalize_mechanic_key(q.label) == needle
            || q.aliases
                .iter()
                .any(|a| normalize_mechanic_key(a) == needle)
    })
}

pub(crate) fn normalize_mechanic_key(s: &str) -> String {
    s.trim()
        .to_ascii_lowercase()
        .replace(['_', '-'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
