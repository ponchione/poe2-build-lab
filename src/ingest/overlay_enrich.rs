use serde_json::{Map as JsonMap, Value as JsonValue, json};

use super::lua_dump::{json_str, json_strs};
use super::overlay::OverlayEntity;
use super::util::push_unique;

/// Enriches an overlay entity's JSON payload with `_overlay` provenance, `tags`, and synthesized
/// canonical stat-line fields (`explicit_lines`/`implicit_lines`, `stat_sets`, `clean_stats`,
/// `lines`) from `payload.raw` / `body` / `tags` when absent (H10).
pub(super) fn enrich_overlay_payload(ent: &OverlayEntity, obj: &mut JsonMap<String, JsonValue>) {
    obj.insert(
        "_overlay".to_string(),
        json!({
            "source_url": ent.source_url,
            "verified_on": ent.verified_on,
        }),
    );

    if !ent.tags.is_empty() {
        let mut merged_tags: Vec<String> = json_strs(obj, &["tags"])
            .into_iter()
            .map(ToString::to_string)
            .collect();
        for tag in &ent.tags {
            push_unique(&mut merged_tags, tag.trim());
        }
        obj.insert("tags".to_string(), json!(merged_tags));
        if ent.kind == "mod" && !has_non_empty_str_array(obj, "mod_tags") {
            obj.insert("mod_tags".to_string(), json!(merged_tags));
        }
    }

    let body_lines = split_non_empty_lines(ent.body.as_deref().unwrap_or(""));

    match ent.kind.as_str() {
        "unique" => {
            let has_lines = ["explicit_lines", "implicit_lines", "buff_lines"]
                .into_iter()
                .any(|key| has_non_empty_str_array(obj, key));
            if !has_lines {
                let id_base = ent.id.split_once(", ").map(|(_, base)| base.trim());
                let base_name = obj
                    .get("base_name")
                    .and_then(JsonValue::as_str)
                    .or(id_base.filter(|base| !base.is_empty()));
                let (implicit, mut explicit) = extract_overlay_unique_lines_from_raw(
                    json_str(obj, "raw"),
                    &ent.name,
                    base_name,
                );
                for line in &body_lines {
                    if !implicit.contains(line) {
                        push_unique(&mut explicit, line);
                    }
                }
                for (key, lines) in [("implicit_lines", implicit), ("explicit_lines", explicit)] {
                    if !lines.is_empty() {
                        obj.insert(key.to_string(), json!(lines));
                    }
                }
            }
        }
        "gem" | "support" | "skill" => {
            let has_stat_sets = obj
                .get("stat_sets")
                .and_then(JsonValue::as_array)
                .is_some_and(|a| !a.is_empty());
            if !has_stat_sets && !body_lines.is_empty() {
                obj.insert(
                    "stat_sets".to_string(),
                    json!([{
                        "label": ent.name,
                        "described_lines": body_lines,
                    }]),
                );
            }
        }
        "passive"
            if !has_non_empty_str_array(obj, "clean_stats")
                && !has_non_empty_str_array(obj, "stats")
                && !body_lines.is_empty() =>
        {
            obj.insert("clean_stats".to_string(), json!(body_lines));
        }
        "mod" if !has_non_empty_str_array(obj, "lines") && !body_lines.is_empty() => {
            obj.insert("lines".to_string(), json!(body_lines));
        }
        "base" if !has_non_empty_str_array(obj, "implicit_lines") && !body_lines.is_empty() => {
            obj.insert("implicit_lines".to_string(), json!(body_lines));
        }
        _ => {}
    }
}

fn has_non_empty_str_array(obj: &JsonMap<String, JsonValue>, key: &str) -> bool {
    obj.get(key)
        .and_then(JsonValue::as_array)
        .is_some_and(|arr| {
            arr.iter()
                .any(|v| v.as_str().is_some_and(|s| !s.trim().is_empty()))
        })
}

fn split_non_empty_lines(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        push_unique(&mut out, &strip_leading_pob_tags(line));
    }
    out
}

/// Strips leading PoB2 item-mod brace tags such as `{tags:chaos}`, `{variant:1}`, `{enchant}`.
pub(crate) fn strip_leading_pob_tags(mut s: &str) -> String {
    loop {
        let trimmed = s.trim_start();
        if let Some(rest) = trimmed.strip_prefix('{')
            && let Some(close_idx) = rest.find('}')
        {
            s = &rest[close_idx + 1..];
            continue;
        }
        return trimmed.trim_end().to_string();
    }
}

/// Extracts `(implicit_lines, explicit_lines)` from a PoB2-style `raw` unique item text block.
pub(crate) fn extract_overlay_unique_lines_from_raw(
    raw: &str,
    name: &str,
    base_name: Option<&str>,
) -> (Vec<String>, Vec<String>) {
    let mut implicit_lines = Vec::new();
    let mut explicit_lines = Vec::new();
    let mut pending_implicits: usize = 0;
    let mut skipped_name = false;
    let mut skipped_base = false;
    let mut saw_mod_section = false;

    for raw_line in raw.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.chars().all(|c| c == '-') {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("implicits:") {
            pending_implicits = rest.trim().parse::<usize>().unwrap_or(0);
            saw_mod_section = true;
            continue;
        }
        if is_overlay_raw_header_line(&lower) {
            continue;
        }
        if !saw_mod_section {
            if !skipped_name && trimmed.eq_ignore_ascii_case(name) {
                skipped_name = true;
                continue;
            }
            if !skipped_base
                && let Some(base) = base_name
                && trimmed.eq_ignore_ascii_case(base)
            {
                skipped_base = true;
                continue;
            }
        }
        let cleaned = strip_leading_pob_tags(trimmed);
        if cleaned.is_empty() {
            continue;
        }
        saw_mod_section = true;
        if pending_implicits > 0 {
            push_unique(&mut implicit_lines, &cleaned);
            pending_implicits -= 1;
        } else {
            push_unique(&mut explicit_lines, &cleaned);
        }
    }

    (implicit_lines, explicit_lines)
}

fn is_overlay_raw_header_line(lower: &str) -> bool {
    const EXACT: &[&str] = &[
        "corrupted",
        "unidentified",
        "mirrored",
        "historic",
        "foil",
        "synthesised",
        "fractured",
        "split",
    ];
    if EXACT.contains(&lower) {
        return true;
    }
    const PREFIXES: &[&str] = &[
        "rarity:",
        "item class:",
        "item level:",
        "levelreq:",
        "quality:",
        "sockets:",
        "variant:",
        "version:",
        "selected variant:",
        "selected alt variant",
        "has alt variant",
        "league:",
        "source:",
        "limited to:",
        "radius:",
        "armour:",
        "evasion:",
        "evasion rating:",
        "energy shield:",
        "physical damage:",
        "elemental damage:",
        "chaos damage:",
        "critical hit chance:",
        "critical strike chance:",
        "attacks per second:",
        "weapon range:",
        "block:",
        "chance to block:",
        "charm slots:",
        "duration:",
        "unique id:",
        "requirements:",
        "level:",
        "str:",
        "dex:",
        "int:",
        "requires ",
        "catalyst:",
        "catalyst quality:",
    ];
    PREFIXES.iter().any(|p| lower.starts_with(p))
}

pub(super) fn derive_overlay_body(payload: &JsonMap<String, JsonValue>) -> String {
    json_strs(
        payload,
        &[
            "raw",
            "description",
            "implicit",
            "stat",
            "stats",
            "clean_stats",
            "lines",
            "buff_lines",
            "enchant_lines",
            "rune_lines",
            "explicit_lines",
            "implicit_lines",
        ],
    )
    .join("\n")
}
