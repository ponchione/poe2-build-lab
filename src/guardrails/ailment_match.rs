use anyhow::Result;

use crate::buildspec::BuildSpec;
use crate::db::IndexDb;
use crate::ingest::clean_skilltree_stat_text;

use super::db_cache::json_strs;
use super::types::{
    find_enabled_matching_gems, parse_raw_item_header, resolve_gem_or_skill_candidate_ids,
    strip_canonical_entity_prefix,
};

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

    let candidate_ids = resolve_gem_or_skill_candidate_ids(db, norm_ref)?;
    let matched_ids: Vec<(String, bool)> = find_enabled_matching_gems(spec, &candidate_ids, None)
        .into_iter()
        .filter_map(|gem| {
            if !gem.id.is_empty()
                && candidate_ids
                    .iter()
                    .any(|c| c.eq_ignore_ascii_case(&gem.id))
            {
                Some((gem.id.clone(), false))
            } else {
                gem.skill_id.as_ref().map(|sid| (sid.clone(), true))
            }
        })
        .collect();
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
        let granted_effect_id = row
            .json
            .get("granted_effect_id")
            .and_then(serde_json::Value::as_str);
        for effect_id in granted_effect_id
            .into_iter()
            .chain(json_strs(&row.json, "additional_granted_effect_ids"))
        {
            if let Some(skill_row) = db.get_entity("skill", effect_id, "")? {
                collect_gem_or_skill_texts(&skill_row.json, &mut texts);
            }
        }

        if texts.iter().any(|t| line_mitigates_ailment(t, ail)) {
            return Ok(true);
        }
    }

    Ok(false)
}

fn push_non_empty_parts(raw: &str, sep: &[char], out: &mut Vec<String>) {
    out.extend(
        raw.split(sep)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
    );
}

fn collect_gem_or_skill_texts(json: &serde_json::Value, out: &mut Vec<String>) {
    if let Some(desc) = json.get("description").and_then(serde_json::Value::as_str) {
        push_non_empty_parts(desc, &['.', '\n'], out);
    }
    for desc in json_strs(json, "additional_descriptions") {
        push_non_empty_parts(desc, &['.', '\n'], out);
    }
    if let Some(cov) = json
        .get("coverage_lines")
        .and_then(serde_json::Value::as_array)
    {
        for line in cov
            .iter()
            .filter_map(|e| e.get("line").and_then(serde_json::Value::as_str))
        {
            push_non_empty_parts(line, &['\n', '\r'], out);
        }
    }
}

pub(crate) fn is_elemental_ailment(ail: &str) -> bool {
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

pub(crate) fn line_has_ailment_threshold(text: &str, ail: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if !lower.contains("threshold") || lower.contains("enemy") {
        return false;
    }
    match ail {
        "stun" => lower.contains("stun"),
        _ if is_elemental_ailment(ail) => {
            lower.contains("ailment threshold")
                || ailment_keywords(ail).iter().any(|kw| lower.contains(kw))
        }
        _ => ailment_keywords(ail).iter().any(|kw| lower.contains(kw)),
    }
}

pub(crate) fn line_mitigates_ailment(line: &str, ail: &str) -> bool {
    let lower = clean_skilltree_stat_text(line).to_ascii_lowercase();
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
        "bleed" | "bleeding" => &["bleed", "staunching"],
        "poison" => &["poison", "antidote"],
        "stun" => &["stun", "stone charm", "unwavering"],
        "shock" => &["shock", "grounding"],
        "ignite" | "burn" => &["ignite", "burn", "dousing"],
        "chill" => &["chill"],
        "slow" => &["slow", "silver charm"],
        "curse" => &["curse", "cleansing"],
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
                lines.extend(json_strs(&val, field).map(str::to_string));
            }
        }
    }
    Ok(lines)
}
