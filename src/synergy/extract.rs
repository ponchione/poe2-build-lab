use std::collections::BTreeSet;

use serde_json::Value as JsonValue;

use crate::ingest::{
    clean_skilltree_stat_text, extract_overlay_unique_lines_from_raw, strip_leading_pob_tags,
};

pub(super) fn classify_entity_category(kind: &str, json_val: &JsonValue) -> &'static str {
    match kind {
        "gem" => "gem",
        "support" => "support",
        "unique" => "unique",
        "passive" => {
            let Some(obj) = json_val.as_object() else {
                return "passive";
            };
            let is_keystone = json_bool(obj, "isKeystone");
            let is_notable = json_bool(obj, "isNotable");
            let is_mc_opt = json_bool(obj, "isMultipleChoiceOption");
            let is_asc = obj
                .get("ascendancyId")
                .and_then(JsonValue::as_str)
                .is_some_and(|s| !s.is_empty());
            if is_keystone {
                "keystone"
            } else if is_asc && is_notable {
                "ascendancy_notable"
            } else if is_asc && is_mc_opt {
                "ascendancy_option"
            } else if is_asc {
                "ascendancy_passive"
            } else if is_notable {
                "notable"
            } else {
                "passive"
            }
        }
        _ => "other",
    }
}

pub(super) fn category_rank(cat: &str) -> u8 {
    match cat {
        "gem" => 0,
        "unique" => 1,
        "keystone" => 2,
        "ascendancy_notable" => 3,
        "ascendancy_option" => 4,
        "support" => 5,
        "notable" => 6,
        "ascendancy_passive" => 7,
        _ => 8,
    }
}

fn push_unique_line(out: &mut Vec<String>, line: String) {
    let trimmed = line.trim().to_string();
    if !trimmed.is_empty() && !out.iter().any(|existing| existing == &trimmed) {
        out.push(trimmed);
    }
}

fn push_split_lines(out: &mut Vec<String>, text: &str, strip_pob: bool) {
    for sub in text.lines() {
        let cleaned = if strip_pob {
            strip_leading_pob_tags(sub.trim())
        } else {
            sub.trim().to_string()
        };
        push_unique_line(out, cleaned);
    }
}

pub(super) fn extract_entity_text_lines(
    kind: &str,
    name: &str,
    json_val: &JsonValue,
) -> Vec<String> {
    let Some(obj) = json_val.as_object() else {
        return Vec::new();
    };
    let mut out = Vec::new();

    match kind {
        "gem" | "support" => {
            if let Some(desc) = json_str(obj, "description") {
                push_split_lines(&mut out, desc, false);
            }
            for desc in json_str_vec(obj, "additional_descriptions") {
                push_split_lines(&mut out, &desc, false);
            }
            if let Some(stat_sets) = obj.get("stat_sets").and_then(JsonValue::as_array) {
                for ss in stat_sets {
                    if let Some(lines) = ss.get("described_lines").and_then(JsonValue::as_array) {
                        for l in lines.iter().filter_map(JsonValue::as_str) {
                            push_split_lines(&mut out, l, false);
                        }
                    }
                }
            }
            if out.is_empty() || obj.contains_key("_overlay") {
                if let Some(body) = json_str(obj, "body") {
                    push_split_lines(&mut out, body, true);
                }
                for l in json_str_vec(obj, "lines") {
                    push_split_lines(&mut out, &l, true);
                }
            }
        }
        "unique" => {
            for key in [
                "buff_lines",
                "enchant_lines",
                "rune_lines",
                "implicit_lines",
                "explicit_lines",
            ] {
                for l in json_str_vec(obj, key) {
                    push_split_lines(&mut out, &l, false);
                }
            }
            if out.is_empty()
                && let Some(raw) = json_str(obj, "raw")
            {
                let eff_name = if name.is_empty() {
                    json_str(obj, "name").unwrap_or("")
                } else {
                    name
                };
                let base_name = json_str(obj, "base_name");
                let (imp, exp) = extract_overlay_unique_lines_from_raw(raw, eff_name, base_name);
                for l in imp.into_iter().chain(exp) {
                    push_split_lines(&mut out, &l, false);
                }
            }
            if out.is_empty() || obj.contains_key("_overlay") {
                if let Some(body) = json_str(obj, "body") {
                    push_split_lines(&mut out, body, true);
                }
                for l in json_str_vec(obj, "lines") {
                    push_split_lines(&mut out, &l, true);
                }
                for key in ["implicit", "stat"] {
                    if let Some(s) = json_str(obj, key) {
                        push_split_lines(&mut out, s, true);
                    }
                }
            }
        }
        "passive" => {
            let clean = json_str_vec(obj, "clean_stats");
            if !clean.is_empty() {
                for l in clean {
                    push_split_lines(&mut out, &l, false);
                }
            } else {
                for s in json_str_vec(obj, "stats") {
                    let cleaned = clean_skilltree_stat_text(&s);
                    push_split_lines(&mut out, &cleaned, false);
                }
            }
            if out.is_empty()
                && let Some(veffs) = obj.get("variantEffects").and_then(JsonValue::as_array)
            {
                for eff in veffs {
                    if let Some(sarr) = eff.get("stats").and_then(JsonValue::as_array) {
                        for st in sarr.iter().filter_map(JsonValue::as_str) {
                            let cleaned = clean_skilltree_stat_text(st);
                            push_split_lines(&mut out, &cleaned, false);
                        }
                    }
                }
            }
            if out.is_empty() || obj.contains_key("_overlay") {
                if let Some(body) = json_str(obj, "body") {
                    push_split_lines(&mut out, body, true);
                }
                for l in json_str_vec(obj, "lines") {
                    push_split_lines(&mut out, &l, true);
                }
            }
        }
        _ => {}
    }
    out
}

pub(super) fn extract_entity_tags(kind: &str, scope: &str, json_val: &JsonValue) -> Vec<String> {
    let Some(obj) = json_val.as_object() else {
        return Vec::new();
    };
    let mut tags = Vec::new();
    let mut push_unique = |val: &str| {
        if !val.is_empty() && !tags.iter().any(|t| t == val) {
            tags.push(val.to_string());
        }
    };

    match kind {
        "gem" | "support" => {
            for t in json_str_vec(obj, "tags") {
                push_unique(&t);
            }
        }
        "unique" => {
            for key in ["category", "item_type", "base_name", "league"] {
                if let Some(v) = json_str(obj, key) {
                    push_unique(v);
                }
            }
            for t in json_str_vec(obj, "tags") {
                push_unique(&t);
            }
        }
        "passive" => {
            push_unique(classify_entity_category(kind, json_val));
            if let Some(aid) = json_str(obj, "ascendancyId") {
                push_unique("ascendancy");
                push_unique(aid);
            }
            if let Some(aname) = json_str(obj, "ascendancy_name") {
                push_unique(aname);
            }
            if !scope.is_empty() {
                push_unique(scope);
            }
        }
        _ => {}
    }
    if obj.contains_key("_overlay") {
        for t in json_str_vec(obj, "tags") {
            push_unique(&t);
        }
        push_unique("overlay");
    }
    tags
}

pub(super) fn collect_significant_tags(
    tags: &[String],
    skill_types: &BTreeSet<String>,
) -> BTreeSet<String> {
    const BOILERPLATE: &[&str] = &[
        "grants_active_skill",
        "support",
        "notable",
        "keystone",
        "passive",
        "anointable",
        "repeatable",
        "strength",
        "dexterity",
        "intelligence",
        "sustained",
        "conditional",
        "persistent",
        "buff",
        "ascendancy",
        "ascendancy_notable",
        "ascendancy_option",
        "ascendancy_passive",
    ];
    let mut out = BTreeSet::new();
    for t in tags {
        let low = t.to_ascii_lowercase();
        if !BOILERPLATE.contains(&low.as_str()) {
            out.insert(low);
        }
    }
    for st in skill_types {
        let low = st.to_ascii_lowercase();
        if matches!(
            low.as_str(),
            "attack"
                | "spell"
                | "melee"
                | "projectile"
                | "area"
                | "fire"
                | "cold"
                | "lightning"
                | "chaos"
                | "physical"
                | "minion"
                | "totem"
                | "curse"
                | "trap"
                | "grenade"
                | "warcry"
                | "shapeshift"
                | "strike"
                | "slam"
                | "bow"
                | "crossbow"
                | "spear"
                | "sword"
                | "quarterstaff"
                | "shield"
        ) {
            out.insert(low);
        }
    }
    out
}

pub(super) fn collect_domain_terms(
    name: &str,
    lines: &[String],
    tags: &[String],
) -> BTreeSet<String> {
    const DOMAIN_TERMS: &[(&str, &[&str])] = &[
        ("physical", &["physical"]),
        ("fire", &["fire", "ignite", "flammability", "burning"]),
        ("cold", &["cold", "freeze", "frozen", "chill", "shatter"]),
        ("lightning", &["lightning", "shock", "electrocute"]),
        ("chaos", &["chaos", "poison", "wither"]),
        ("bleeding", &["bleed", "blood loss", "incision"]),
        ("poison", &["poison"]),
        ("ignite", &["ignite", "ignited", "flammability"]),
        ("freeze", &["freeze", "frozen", "shatter"]),
        ("shock", &["shock"]),
        ("electrocute", &["electrocut"]),
        (
            "armour_break",
            &[
                "broken armour",
                "break armour",
                "breaks armour",
                "armour break",
            ],
        ),
        ("pin", &["pinning", "pinned", "pin buildup"]),
        ("stun", &["stun"]),
        ("critical", &["critical"]),
        ("frenzy_charge", &["frenzy charge"]),
        ("power_charge", &["power charge"]),
        ("endurance_charge", &["endurance charge"]),
        ("rage", &["rage"]),
        ("thorns", &["thorns", "retaliat"]),
        ("curse", &["curse"]),
        ("wither", &["wither"]),
        ("exposure", &["exposure"]),
        ("remnant", &["remnant", "infusion"]),
        ("corpse", &["corpse"]),
        ("minion", &["minion", "companion"]),
        ("totem", &["totem"]),
        ("presence", &["presence"]),
        ("block", &["block", "parr"]),
        ("charm", &["charm"]),
        ("flask", &["flask"]),
        ("stealth", &["stealth", "ambush"]),
        ("impale", &["impal"]),
        ("blind", &["blind"]),
        ("attack", &["attack"]),
        ("spell", &["spell"]),
        ("melee", &["melee", "strike", "slam"]),
        (
            "projectile",
            &["projectile", "bow", "crossbow", "spear", "bolt", "arrow"],
        ),
        ("energy_shield", &["energy shield"]),
        ("life", &["maximum life", "life flask", "life leech"]),
        ("mana", &["maximum mana", "mana flask"]),
    ];

    let mut blob = name.to_ascii_lowercase();
    blob.push(' ');
    for t in tags {
        blob.push_str(&t.to_ascii_lowercase());
        blob.push(' ');
    }
    for l in lines {
        blob.push_str(&l.to_ascii_lowercase());
        blob.push(' ');
    }

    let mut out = BTreeSet::new();
    for &(canonical, needles) in DOMAIN_TERMS {
        if needles.iter().any(|n| blob.contains(n)) {
            out.insert(canonical.to_string());
        }
    }
    out
}

pub(super) fn json_bool(obj: &serde_json::Map<String, JsonValue>, key: &str) -> bool {
    obj.get(key).and_then(JsonValue::as_bool).unwrap_or(false)
}

pub(super) fn json_str<'a>(
    obj: &'a serde_json::Map<String, JsonValue>,
    key: &str,
) -> Option<&'a str> {
    obj.get(key)
        .and_then(JsonValue::as_str)
        .filter(|s| !s.is_empty())
}

pub(super) fn json_str_vec(obj: &serde_json::Map<String, JsonValue>, key: &str) -> Vec<String> {
    obj.get(key)
        .and_then(JsonValue::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(JsonValue::as_str)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}
