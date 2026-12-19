use serde::{Deserialize, Serialize};

use super::clipboard_filter::starts_with_ascii_ci;
use super::waystone_modmap::is_numeric_range_token;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParsedWaystoneMod {
    pub raw: String,
    pub normalized: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub affix_name: Option<String>,
    #[serde(default)]
    pub is_implicit: bool,
    #[serde(default)]
    pub is_desecrated: bool,
    #[serde(default)]
    pub values: Vec<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParsedWaystone {
    pub name: String,
    pub base_type: String,
    pub rarity: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area_level: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_level: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waystone_drop_chance_pct: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_quantity_pct: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_rarity_pct: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_size_pct: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revives_available: Option<u8>,
    #[serde(default)]
    pub corrupted: bool,
    #[serde(default)]
    pub unidentified: bool,
    pub mods: Vec<ParsedWaystoneMod>,
}

/// Normalize PoE 2 `Ctrl+Alt+C` roll-range syntax (`38(35-40)%` -> `38%`, `-11(-12--9)%` -> `-11%`)
/// and strip trailing `(implicit)` / `(augmented)` / `(desecrated)` / `(fractured)` tags.
pub fn normalize_waystone_mod_line(raw: &str) -> (String, bool, bool) {
    let mut s = raw.trim().to_string();
    let mut is_implicit = false;
    let mut is_desecrated = false;
    loop {
        let lower = s.to_ascii_lowercase();
        if lower.ends_with("(implicit)") || lower.ends_with("(enchant)") {
            is_implicit = true;
            let suffix_len = if lower.ends_with("(implicit)") { 10 } else { 9 };
            s.truncate(s.len() - suffix_len);
        } else if lower.ends_with("(desecrated)") {
            is_desecrated = true;
            s.truncate(s.len() - 12);
        } else if lower.ends_with("(augmented)") || lower.ends_with("(fractured)") {
            s.truncate(s.len() - 11);
        } else if lower.ends_with("(crafted)") {
            s.truncate(s.len() - 9);
        } else {
            break;
        }
        s = s.trim_end().to_string();
    }
    (
        strip_alt_roll_ranges(&s).trim().to_string(),
        is_implicit,
        is_desecrated,
    )
}

fn strip_alt_roll_ranges(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'('
            && let Some(close_rel) = input[i..].find(')')
        {
            let inner = &input[i + 1..i + close_rel];
            let preceded_by_digit = out.chars().next_back().is_some_and(|c| c.is_ascii_digit());
            if preceded_by_digit && is_numeric_range_token(inner) {
                i += close_rel + 1;
                continue;
            }
        }
        let ch = input[i..].chars().next().expect("valid utf8 boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

pub(crate) fn extract_numbers(text: &str) -> Vec<f64> {
    let mut nums = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        let starts_num = b.is_ascii_digit()
            || ((b == b'-' || b == b'+')
                && i + 1 < bytes.len()
                && bytes[i + 1].is_ascii_digit()
                && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric()));
        if starts_num {
            let start = i;
            if b == b'-' || b == b'+' {
                i += 1;
            }
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            if let Ok(val) = text[start..i].parse::<f64>() {
                nums.push(val);
            }
        } else {
            i += 1;
        }
    }
    nums
}

fn parse_advanced_mod_affix_name(line: &str) -> Option<String> {
    if !line.starts_with('{') || !line.ends_with('}') {
        return None;
    }
    let rest = &line[line.find('"')? + 1..];
    let name = rest[..rest.find('"')?].trim();
    (!name.is_empty()).then(|| name.to_string())
}

fn parse_signed_int_after_colon(line: &str) -> Option<i32> {
    let (_, val) = line.split_once(':')?;
    let (cleaned, _, _) = normalize_waystone_mod_line(val);
    cleaned
        .split_whitespace()
        .next()?
        .trim_end_matches('%')
        .trim_start_matches('+')
        .parse::<i32>()
        .ok()
}

fn parse_u8_after_colon(line: &str) -> Option<u8> {
    parse_signed_int_after_colon(line).and_then(|v| u8::try_from(v).ok())
}

fn parse_tier_from_base(text: &str) -> Option<u8> {
    let lower = text.to_ascii_lowercase();
    let rest = &lower[lower.find("tier ")? + 5..];
    rest.chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse::<u8>()
        .ok()
}

fn is_waystone_flavour_section(lines: &[&str]) -> bool {
    lines.iter().any(|l| {
        let lower = l.to_ascii_lowercase();
        lower.starts_with("can be used in a map device")
            || lower.starts_with("waystones can only be used once")
            || lower.starts_with("travel to this map")
            || lower.starts_with("right click")
            || lower.starts_with("place into a map device")
    })
}

/// Parse a raw PoE 2 Waystone clipboard block (`Ctrl+C` or `Ctrl+Alt+C`).
pub fn parse_waystone_text(raw: &str) -> ParsedWaystone {
    let cleaned = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let mut sections: Vec<Vec<&str>> = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    for line in cleaned.split(['\n', '\r']).map(str::trim) {
        if line.is_empty() {
            continue;
        }
        if line.len() >= 8 && line.bytes().all(|b| b == b'-') {
            if !current.is_empty() {
                sections.push(std::mem::take(&mut current));
            }
            continue;
        }
        current.push(line);
    }
    if !current.is_empty() {
        sections.push(current);
    }

    let mut rarity = "Normal".to_string();
    let mut header_names: Vec<String> = Vec::new();
    if let Some(first_sec) = sections.first() {
        for &line in first_sec {
            if starts_with_ascii_ci(line, "item class:") {
                continue;
            }
            if starts_with_ascii_ci(line, "rarity:") {
                let v = line["rarity:".len()..].trim();
                if !v.is_empty() {
                    rarity = v.to_string();
                }
                continue;
            }
            header_names.push(line.to_string());
        }
    }

    let (name, base_type) = match header_names.len() {
        0 => ("Waystone".to_string(), "Waystone".to_string()),
        1 => (header_names[0].clone(), header_names[0].clone()),
        _ => (header_names[0].clone(), header_names[1].clone()),
    };

    let mut ws = ParsedWaystone {
        tier: parse_tier_from_base(&base_type).or_else(|| parse_tier_from_base(&name)),
        name,
        base_type,
        rarity,
        area_level: None,
        item_level: None,
        waystone_drop_chance_pct: None,
        item_quantity_pct: None,
        item_rarity_pct: None,
        pack_size_pct: None,
        revives_available: None,
        corrupted: false,
        unidentified: false,
        mods: Vec::new(),
    };

    for sec in sections.iter().skip(1) {
        if is_waystone_flavour_section(sec) {
            continue;
        }
        let mut pending_affix: Option<String> = None;
        for &line in sec {
            if line.eq_ignore_ascii_case("corrupted") {
                ws.corrupted = true;
            } else if line.eq_ignore_ascii_case("unidentified") {
                ws.unidentified = true;
            } else if line.eq_ignore_ascii_case("mirrored") || line.eq_ignore_ascii_case("split") {
                continue;
            } else if starts_with_ascii_ci(line, "waystone tier:")
                || starts_with_ascii_ci(line, "map tier:")
            {
                ws.tier = parse_u8_after_colon(line).or(ws.tier);
            } else if starts_with_ascii_ci(line, "area level:")
                || starts_with_ascii_ci(line, "monster level:")
            {
                ws.area_level = parse_u8_after_colon(line).or(ws.area_level);
            } else if starts_with_ascii_ci(line, "item level:") {
                ws.item_level = parse_u8_after_colon(line).or(ws.item_level);
            } else if starts_with_ascii_ci(line, "waystone drop chance:") {
                ws.waystone_drop_chance_pct = parse_signed_int_after_colon(line);
            } else if starts_with_ascii_ci(line, "item quantity:") {
                ws.item_quantity_pct = parse_signed_int_after_colon(line);
            } else if starts_with_ascii_ci(line, "item rarity:") {
                ws.item_rarity_pct = parse_signed_int_after_colon(line);
            } else if starts_with_ascii_ci(line, "monster pack size:") {
                ws.pack_size_pct = parse_signed_int_after_colon(line);
            } else if starts_with_ascii_ci(line, "revives available:") {
                ws.revives_available = parse_u8_after_colon(line);
            } else if starts_with_ascii_ci(line, "quality:")
                || starts_with_ascii_ci(line, "note:")
                || starts_with_ascii_ci(line, "prefix:")
                || starts_with_ascii_ci(line, "suffix:")
            {
                continue;
            } else if line.starts_with('{') && line.ends_with('}') {
                pending_affix = parse_advanced_mod_affix_name(line);
            } else {
                let (normalized, is_implicit, is_desecrated) = normalize_waystone_mod_line(line);
                if !normalized.is_empty() {
                    let values = extract_numbers(&normalized);
                    ws.mods.push(ParsedWaystoneMod {
                        raw: line.to_string(),
                        normalized,
                        affix_name: pending_affix.clone(),
                        is_implicit,
                        is_desecrated,
                        values,
                    });
                }
            }
        }
    }
    ws
}
