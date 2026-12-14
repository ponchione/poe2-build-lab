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

pub(crate) const SAVED_MECHANIC_QUERIES: &[SavedMechanicQuery] = &[
    SavedMechanicQuery {
        id: "armour-break",
        label: "Armour Break",
        fts_expr: "\"armour\" AND (\"break\" OR \"broken\" OR \"breaking\")",
        match_terms: &[
            "break",
            "broken",
            "breaking",
            "armour break",
            "broken armour",
        ],
        aliases: &[
            "armour break",
            "broken armour",
            "break armour",
            "armor break",
        ],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "bleed",
        label: "Bleed",
        fts_expr: "\"bleed\" OR \"bleeding\" OR \"blood loss\" OR \"incision\"",
        match_terms: &["bleed", "blood loss", "incision", "aggravat"],
        aliases: &["bleeding", "blood loss", "aggravate bleed"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "poison",
        label: "Poison",
        fts_expr: "\"poison\" OR \"poisoned\" OR \"poisoning\"",
        match_terms: &["poison"],
        aliases: &["poisoned", "poisoning"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "ignite",
        label: "Ignite",
        fts_expr: "\"ignite\" OR \"ignited\" OR \"igniting\" OR \"flammability\"",
        match_terms: &["ignit", "flammability", "burn"],
        aliases: &["ignited", "igniting", "flammability", "burn", "burning"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "freeze",
        label: "Freeze",
        fts_expr: "\"freeze\" OR \"frozen\" OR \"freezing\" OR \"shatter\" OR \"shattering\"",
        match_terms: &["freez", "frozen", "shatter"],
        aliases: &["frozen", "freezing", "shatter"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "shock",
        label: "Shock",
        fts_expr: "\"shock\" OR \"shocked\" OR \"shocking\"",
        match_terms: &["shock"],
        aliases: &["shocked", "shocking"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "electrocute",
        label: "Electrocute",
        fts_expr: "\"electrocute\" OR \"electrocuted\" OR \"electrocuting\" OR \"electrocution\"",
        match_terms: &["electrocut"],
        aliases: &["electrocuted", "electrocuting", "electrocution"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "pin",
        label: "Pin",
        fts_expr: "\"pin\" OR \"pinned\" OR \"pinning\"",
        match_terms: &["pin", "pinned", "pinning"],
        aliases: &["pinned", "pinning"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "frenzy-charge",
        label: "Frenzy Charge",
        fts_expr: "\"frenzy\" AND (\"charge\" OR \"charges\")",
        match_terms: &["frenzy charge"],
        aliases: &["frenzy", "frenzy charge", "frenzy charges"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "power-charge",
        label: "Power Charge",
        fts_expr: "\"power\" AND (\"charge\" OR \"charges\")",
        match_terms: &["power charge"],
        aliases: &["power", "power charge", "power charges"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "endurance-charge",
        label: "Endurance Charge",
        fts_expr: "\"endurance\" AND (\"charge\" OR \"charges\")",
        match_terms: &["endurance charge"],
        aliases: &["endurance", "endurance charge", "endurance charges"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "rage",
        label: "Rage",
        fts_expr: "\"rage\"",
        match_terms: &["rage"],
        aliases: &[],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "thorns",
        label: "Thorns",
        fts_expr: "\"thorns\"",
        match_terms: &["thorns", "retaliat"],
        aliases: &["retaliate"],
        defensive_mechanic: true,
    },
    SavedMechanicQuery {
        id: "curse",
        label: "Curse",
        fts_expr: "\"curse\" OR \"cursed\" OR \"curses\"",
        match_terms: &["curse"],
        aliases: &["cursed", "curses", "hex"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "wither",
        label: "Wither",
        fts_expr: "\"wither\" OR \"withered\" OR \"withering\"",
        match_terms: &["wither"],
        aliases: &["withered", "withering"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "exposure",
        label: "Exposure",
        fts_expr: "\"exposure\"",
        match_terms: &["exposure"],
        aliases: &[],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "stun",
        label: "Stun",
        fts_expr: "\"stun\" OR \"stunned\" OR \"stunning\"",
        match_terms: &["stun"],
        aliases: &["heavy stun", "stunned", "stunning"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "critical",
        label: "Critical Hit",
        fts_expr: "\"critical\"",
        match_terms: &["critical"],
        aliases: &["crit", "critical hit", "critical hits"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "remnant",
        label: "Remnant & Infusion",
        fts_expr: "\"remnant\" OR \"remnants\" OR \"infusion\"",
        match_terms: &["remnant", "infusion"],
        aliases: &["remnants", "infusion", "infusions"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "minion",
        label: "Minion & Companion",
        fts_expr: "\"minion\" OR \"minions\" OR \"companion\" OR \"companions\"",
        match_terms: &["minion", "companion", "offering"],
        aliases: &["minions", "companion", "companions"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "totem",
        label: "Totem",
        fts_expr: "\"totem\" OR \"totems\"",
        match_terms: &["totem"],
        aliases: &["totems"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "presence",
        label: "Presence",
        fts_expr: "\"presence\"",
        match_terms: &["presence"],
        aliases: &[],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "block",
        label: "Block & Parry",
        fts_expr: "\"block\" OR \"blocking\" OR \"parry\" OR \"parried\"",
        match_terms: &["block", "parr"],
        aliases: &["blocking", "parry", "parried"],
        defensive_mechanic: true,
    },
    SavedMechanicQuery {
        id: "charm",
        label: "Charm",
        fts_expr: "\"charm\" OR \"charms\"",
        match_terms: &["charm"],
        aliases: &["charms"],
        defensive_mechanic: true,
    },
    SavedMechanicQuery {
        id: "blind",
        label: "Blind",
        fts_expr: "\"blind\" OR \"blinded\" OR \"blinding\"",
        match_terms: &["blind"],
        aliases: &["blinded", "blinding"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "corpse",
        label: "Corpse",
        fts_expr: "\"corpse\" OR \"corpses\"",
        match_terms: &["corpse"],
        aliases: &["corpses"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "stealth",
        label: "Stealth & Ambush",
        fts_expr: "\"stealth\" OR \"ambush\" OR \"ambushing\"",
        match_terms: &["stealth", "ambush"],
        aliases: &["ambush", "ambushing"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "impale",
        label: "Impale",
        fts_expr: "\"impale\" OR \"impaled\" OR \"impaling\"",
        match_terms: &["impal"],
        aliases: &["impaled", "impaling"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "weapon-set",
        label: "Weapon Set",
        fts_expr: "(\"weapon\" AND \"set\") OR (\"weapon\" AND \"swap\")",
        match_terms: &["weapon set", "weapon swap"],
        aliases: &["weapon set", "weapon swap", "swap"],
        defensive_mechanic: true,
    },
    SavedMechanicQuery {
        id: "deflection",
        label: "Deflection",
        fts_expr: "\"deflect\" OR \"deflection\" OR \"deflecting\" OR \"deflected\"",
        match_terms: &["deflect"],
        aliases: &["deflect", "deflecting", "deflected"],
        defensive_mechanic: true,
    },
    SavedMechanicQuery {
        id: "ward",
        label: "Ward",
        fts_expr: "\"ward\"",
        match_terms: &["ward"],
        aliases: &[],
        defensive_mechanic: true,
    },
    SavedMechanicQuery {
        id: "glory",
        label: "Glory",
        fts_expr: "\"glory\"",
        match_terms: &["glory"],
        aliases: &[],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "combo",
        label: "Combo",
        fts_expr: "\"combo\"",
        match_terms: &["combo"],
        aliases: &[],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "banner",
        label: "Banner",
        fts_expr: "\"banner\" OR \"banners\"",
        match_terms: &["banner"],
        aliases: &["banners"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "shapeshift",
        label: "Shapeshift",
        fts_expr: "\"shapeshift\" OR \"shapeshifted\" OR \"shapeshifting\" OR \"bear\" OR \"wolf\" OR \"wyvern\"",
        match_terms: &["shapeshift", "bear form", "wolf form", "wyvern form"],
        aliases: &["shapeshifted", "shapeshifting", "bear", "wolf", "wyvern"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "darkness",
        label: "Darkness",
        fts_expr: "\"darkness\"",
        match_terms: &["darkness"],
        aliases: &[],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "hazard",
        label: "Hazard",
        fts_expr: "\"hazard\" OR \"hazards\"",
        match_terms: &["hazard"],
        aliases: &["hazards"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "recoup",
        label: "Recoup",
        fts_expr: "\"recoup\" OR \"recouped\" OR \"recouping\"",
        match_terms: &["recoup"],
        aliases: &["recouped", "recouping"],
        defensive_mechanic: true,
    },
    SavedMechanicQuery {
        id: "mark",
        label: "Mark",
        fts_expr: "\"mark\" OR \"marked\" OR \"marks\"",
        match_terms: &["mark", "marked", "marks"],
        aliases: &["marked", "marks"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "command",
        label: "Command",
        fts_expr: "\"command\" AND (\"minion\" OR \"skill\" OR \"companion\")",
        match_terms: &["command"],
        aliases: &["command skill", "minion command"],
        defensive_mechanic: false,
    },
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
