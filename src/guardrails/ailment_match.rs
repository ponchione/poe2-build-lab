use std::collections::BTreeSet;

use anyhow::Result;

use crate::buildspec::BuildSpec;
use crate::db::IndexDb;

use super::types::{parse_raw_item_header, strip_canonical_entity_prefix};

pub(crate) fn verify_enabled_gem_with_ailment(
    spec: &BuildSpec,
    gem_ref: &str,
    ail: &str,
    db: &IndexDb,
) -> Result<bool> {
    let norm_ref = strip_canonical_entity_prefix("gem", gem_ref);
    if norm_ref.is_empty() {
        return Ok(false);
    }

    let mut candidate_ids: BTreeSet<String> = BTreeSet::new();
    candidate_ids.insert(norm_ref.to_string());
    if let Ok(mut stmt) = db.connection().prepare_cached(
        "SELECT id FROM entities WHERE kind IN ('gem', 'support', 'skill') AND name = ?1 COLLATE NOCASE",
    ) {
        let rows = stmt.query_map([norm_ref], |r| r.get::<_, String>(0))?;
        for row in rows {
            candidate_ids.insert(row?);
        }
    }

    let mut matched_ids: Vec<(String, bool)> = Vec::new();
    for group in &spec.skills {
        if !group.enabled {
            continue;
        }
        for gem in &group.gems {
            if !gem.enabled {
                continue;
            }
            if !gem.id.is_empty()
                && candidate_ids
                    .iter()
                    .any(|c| c.eq_ignore_ascii_case(&gem.id))
            {
                matched_ids.push((gem.id.clone(), false));
            } else if let Some(sid) = gem.skill_id.as_deref()
                && candidate_ids.iter().any(|c| c.eq_ignore_ascii_case(sid))
            {
                matched_ids.push((sid.to_string(), true));
            }
        }
    }
    if matched_ids.is_empty() {
        return Ok(false);
    }

    for (id, skill_only) in matched_ids {
        let mut texts: Vec<String> = Vec::new();
        let row_opt = if skill_only {
            db.get_entity("skill", &id, "")?
        } else {
            db.get_entity("gem", &id, "")?
                .or(db.get_entity("support", &id, "")?)
                .or(db.get_entity("skill", &id, "")?)
        };
        let Some(row) = row_opt else {
            continue;
        };
        collect_gem_or_skill_texts(&row.json, &mut texts);
        if let Some(ge_id) = row
            .json
            .get("granted_effect_id")
            .and_then(serde_json::Value::as_str)
            && let Some(skill_row) = db.get_entity("skill", ge_id, "")?
        {
            collect_gem_or_skill_texts(&skill_row.json, &mut texts);
        }
        if let Some(extra_ids) = row
            .json
            .get("additional_granted_effect_ids")
            .and_then(serde_json::Value::as_array)
        {
            for eid_val in extra_ids {
                if let Some(eid) = eid_val.as_str()
                    && let Some(skill_row) = db.get_entity("skill", eid, "")?
                {
                    collect_gem_or_skill_texts(&skill_row.json, &mut texts);
                }
            }
        }

        if texts.iter().any(|t| line_mitigates_ailment(t, ail)) {
            return Ok(true);
        }
    }

    Ok(false)
}

fn collect_gem_or_skill_texts(json: &serde_json::Value, out: &mut Vec<String>) {
    if let Some(desc) = json.get("description").and_then(serde_json::Value::as_str) {
        for sentence in desc.split(['.', '\n']) {
            let s = sentence.trim();
            if !s.is_empty() {
                out.push(s.to_string());
            }
        }
    }
    if let Some(add) = json
        .get("additional_descriptions")
        .and_then(serde_json::Value::as_array)
    {
        for entry in add {
            if let Some(desc) = entry.as_str() {
                for sentence in desc.split(['.', '\n']) {
                    let s = sentence.trim();
                    if !s.is_empty() {
                        out.push(s.to_string());
                    }
                }
            }
        }
    }
    if let Some(cov) = json
        .get("coverage_lines")
        .and_then(serde_json::Value::as_array)
    {
        for entry in cov {
            if let Some(line) = entry.get("line").and_then(serde_json::Value::as_str) {
                for part in line.lines() {
                    let s = part.trim();
                    if !s.is_empty() {
                        out.push(s.to_string());
                    }
                }
            }
        }
    }
}

/// Strip `[Tag|Display]` skilltree markup down to clean text for keyword matching.
pub(crate) fn clean_stat_for_match(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(open) = rest.find('[') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        if let Some(close) = after.find(']') {
            let inner = &after[..close];
            if let Some((_, display)) = inner.split_once('|') {
                out.push_str(display);
            } else {
                out.push_str(inner);
            }
            rest = &after[close + 1..];
        } else {
            out.push('[');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

fn is_elemental_ailment(ail: &str) -> bool {
    matches!(ail, "freeze" | "chill" | "shock" | "ignite" | "burn")
}

fn is_damaging_ailment(ail: &str) -> bool {
    matches!(ail, "bleed" | "bleeding" | "poison" | "ignite" | "burn")
}

fn line_targets_ailment(lower: &str, ail: &str) -> bool {
    if ailment_keywords(ail).iter().any(|kw| lower.contains(kw)) {
        return true;
    }
    if is_elemental_ailment(ail) && lower.contains("elemental ailment") {
        return true;
    }
    if is_damaging_ailment(ail) && lower.contains("damaging ailment") {
        return true;
    }
    lower.contains("all ailments")
        || lower.contains("from ailments")
        || lower.contains("that ailment from yourself")
        || lower.contains("ailments on you")
}

pub(crate) fn line_has_ailment_threshold(lower: &str, ail: &str) -> bool {
    if !lower.contains("threshold") || lower.contains("enemy") {
        return false;
    }
    match ail {
        "stun" => {
            lower.contains("stun threshold")
                || (lower.contains("stun") && lower.contains("threshold"))
        }
        _ if is_elemental_ailment(ail) => {
            lower.contains("elemental ailment threshold")
                || lower.contains("ailment threshold")
                || ailment_keywords(ail).iter().any(|kw| lower.contains(kw))
        }
        _ => {
            lower.contains("ailment threshold")
                || ailment_keywords(ail).iter().any(|kw| lower.contains(kw))
        }
    }
}

pub(crate) fn line_mitigates_ailment(line: &str, ail: &str) -> bool {
    let lower = clean_stat_for_match(line).to_ascii_lowercase();
    if line_has_ailment_threshold(&lower, ail) {
        return true;
    }
    if !line_targets_ailment(&lower, ail) {
        return false;
    }
    if lower.contains("cannot inflict")
        || lower.contains("cannot cause")
        || lower.contains("cannot be evaded")
    {
        return false;
    }

    lower.contains("immune")
        || lower.contains("immunity")
        || lower.contains("unaffected by")
        || lower.contains("avoid")
        || lower.contains("remove")
        || lower.contains("cured")
        || lower.contains("purge")
        || lower.contains("used when")
        || ((lower.contains("cannot be ") || lower.contains("cannot suffer "))
            && !lower.contains("cannot be supported"))
}

fn ailment_keywords(ail: &str) -> &'static [&'static str] {
    match ail {
        "freeze" => &["freeze", "frozen", "thawing"],
        "bleed" | "bleeding" => &["bleed", "bleeding", "staunching"],
        "poison" => &["poison", "poisoned", "antidote"],
        "stun" => &[
            "stun",
            "stunned",
            "heavy stun",
            "light stun",
            "stone charm",
            "unwavering",
        ],
        "shock" => &["shock", "shocked", "grounding"],
        "ignite" | "burn" => &["ignite", "ignited", "burn", "dousing"],
        "chill" => &["chill", "chilled"],
        "slow" => &["slow", "slowed", "silver charm"],
        "curse" => &["curse", "cursed", "cleansing"],
        _ => &["ailment"],
    }
}

pub(crate) fn collect_item_stat_lines(raw: &str) -> Vec<String> {
    const SKIP: &[&str] = &[
        "Rarity:",
        "Item Class:",
        "Quality:",
        "LevelReq:",
        "Implicits:",
        "Sockets:",
        "Item Level:",
        "Unique ID:",
    ];
    raw.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && *l != "--------" && !SKIP.iter().any(|p| l.starts_with(p)))
        .map(ToString::to_string)
        .collect()
}

pub(crate) fn load_item_db_lines(raw: &str, db: &IndexDb) -> Result<Vec<String>> {
    let (_r, title, base_name) = parse_raw_item_header(raw);
    let mut lines = Vec::new();
    let lookups: [(&str, Option<&str>, &[&str]); 2] = [
        (
            "base",
            base_name.as_deref(),
            &["implicit_lines", "explicit_lines", "lines"],
        ),
        (
            "unique",
            title.as_deref(),
            &["implicit_lines", "explicit_lines", "buff_lines", "lines"],
        ),
    ];
    let mut stmt = db.connection().prepare_cached(
        "SELECT json FROM entities WHERE kind = ?1 AND name = ?2 COLLATE NOCASE LIMIT 1",
    )?;
    for (kind, name_opt, fields) in lookups {
        if let Some(name) = name_opt
            && let Ok(row) = stmt.query_row([kind, name], |r| r.get::<_, String>(0))
            && let Ok(val) = serde_json::from_str::<serde_json::Value>(&row)
        {
            for &field in fields {
                if let Some(arr) = val.get(field).and_then(serde_json::Value::as_array) {
                    lines.extend(
                        arr.iter()
                            .filter_map(serde_json::Value::as_str)
                            .map(str::to_string),
                    );
                }
            }
        }
    }
    Ok(lines)
}
