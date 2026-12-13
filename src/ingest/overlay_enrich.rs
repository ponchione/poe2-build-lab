use serde_json::{Map as JsonMap, Value as JsonValue, json};

use super::overlay::OverlayEntity;

/// Enriches an overlay entity's JSON payload with `_overlay` provenance, `tags`, and synthesized
/// canonical stat-line fields (`explicit_lines`/`implicit_lines`, `stat_sets`, `clean_stats`,
/// `lines`) from `payload.raw` / `body` / `tags` when absent (H10).
pub(super) fn enrich_overlay_payload(ent: &OverlayEntity, payload_json: &mut JsonValue) {
    let Some(obj) = payload_json.as_object_mut() else {
        return;
    };

    obj.insert(
        "_overlay".to_string(),
        json!({
            "source_url": ent.source_url,
            "verified_on": ent.verified_on,
        }),
    );

    if !ent.tags.is_empty() {
        let mut merged_tags: Vec<String> = obj
            .get("tags")
            .and_then(JsonValue::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(JsonValue::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        for tag in &ent.tags {
            let trimmed = tag.trim();
            if !trimmed.is_empty() && !merged_tags.iter().any(|t| t == trimmed) {
                merged_tags.push(trimmed.to_string());
            }
        }
        obj.insert("tags".to_string(), json!(merged_tags));
        if ent.kind == "mod" && !has_non_empty_str_array(obj, "mod_tags") {
            obj.insert("mod_tags".to_string(), json!(merged_tags));
        }
    }

    let body_lines: Vec<String> = ent
        .body
        .as_deref()
        .map(split_non_empty_lines)
        .unwrap_or_default();

    match ent.kind.as_str() {
        "unique" => {
            let has_lines = has_non_empty_str_array(obj, "explicit_lines")
                || has_non_empty_str_array(obj, "implicit_lines")
                || has_non_empty_str_array(obj, "buff_lines");
            if !has_lines {
                let base_name = obj
                    .get("base_name")
                    .and_then(JsonValue::as_str)
                    .map(ToString::to_string)
                    .or_else(|| {
                        ent.id
                            .split_once(", ")
                            .map(|(_, b)| b.trim().to_string())
                            .filter(|b| !b.is_empty())
                    });
                let (mut imp_lines, mut exp_lines) = obj
                    .get("raw")
                    .and_then(JsonValue::as_str)
                    .map(|raw| {
                        extract_overlay_unique_lines_from_raw(raw, &ent.name, base_name.as_deref())
                    })
                    .unwrap_or_default();
                for line in &body_lines {
                    if !imp_lines.iter().any(|l| l == line) && !exp_lines.iter().any(|l| l == line)
                    {
                        exp_lines.push(line.clone());
                    }
                }
                if !imp_lines.is_empty() {
                    imp_lines.retain(|l| !l.is_empty());
                    obj.insert("implicit_lines".to_string(), json!(imp_lines));
                }
                if !exp_lines.is_empty() {
                    obj.insert("explicit_lines".to_string(), json!(exp_lines));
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
        let cleaned = strip_leading_pob_tags(line.trim());
        if !cleaned.is_empty() && !out.iter().any(|existing| existing == &cleaned) {
            out.push(cleaned);
        }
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
            if !implicit_lines.iter().any(|l| l == &cleaned) {
                implicit_lines.push(cleaned);
            }
            pending_implicits -= 1;
        } else if !explicit_lines.iter().any(|l| l == &cleaned) {
            explicit_lines.push(cleaned);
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

pub(super) fn derive_overlay_body(payload: &JsonValue) -> String {
    let mut parts = Vec::new();
    if let Some(obj) = payload.as_object() {
        for key in ["raw", "description", "implicit", "stat"] {
            if let Some(s) = obj.get(key).and_then(JsonValue::as_str) {
                parts.push(s.to_string());
            }
        }
        for key in [
            "stats",
            "clean_stats",
            "lines",
            "buff_lines",
            "enchant_lines",
            "rune_lines",
            "explicit_lines",
            "implicit_lines",
        ] {
            if let Some(arr) = obj.get(key).and_then(JsonValue::as_array) {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        parts.push(s.to_string());
                    }
                }
            }
        }
    }
    parts.join("\n")
}
