use crate::buildspec::ItemSpec;

use super::ggg_build::{sanitize_note_preserving_markup, strip_braces};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedItemText {
    pub(crate) rarity: String,
    pub(crate) unidentified: bool,
    pub(crate) title: Option<String>,
    pub(crate) base_name: Option<String>,
    pub(crate) implicits: Vec<String>,
    pub(crate) explicits: Vec<String>,
}

fn starts_with_ascii_ci(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len()
        && s.is_char_boundary(prefix.len())
        && s[..prefix.len()].eq_ignore_ascii_case(prefix)
}

fn is_known_pob_mod_tag(tag_lower: &str) -> bool {
    is_known_clipboard_line_flag(tag_lower)
        || matches!(tag_lower, "disabled" | "prefix" | "suffix")
        || tag_lower.starts_with("range:")
        || tag_lower.starts_with("variant:")
        || tag_lower.starts_with("version:")
        || tag_lower.starts_with("tags:")
        || tag_lower.starts_with("radius:")
        || tag_lower.starts_with("mod:")
}

fn is_known_clipboard_line_flag(flag_lower: &str) -> bool {
    matches!(
        flag_lower,
        "crafted"
            | "enchant"
            | "fractured"
            | "desecrated"
            | "rune"
            | "custom"
            | "scourge"
            | "crucible"
            | "mutated"
            | "exarch"
            | "eater"
            | "synthesis"
            | "implicit"
            | "unscalable"
    )
}

fn is_italic_pob_mod_tag(tag_lower: &str) -> bool {
    matches!(tag_lower, "enchant" | "rune" | "implicit" | "crafted")
}

enum CleanedModLine {
    SkipHeader,
    DisabledMod,
    Active { is_italic: bool, text: String },
}

fn clean_pob_mod_line(raw_line: &str) -> CleanedModLine {
    let mut s = raw_line.trim();
    if s.starts_with('{') && s.ends_with('}') && s.contains(" Modifier ") {
        return CleanedModLine::SkipHeader;
    }
    let mut is_italic_kind = false;

    while s.starts_with('{') {
        let Some(close_idx) = s.find('}') else {
            break;
        };
        let tag = &s[1..close_idx];
        let tag_lower = tag.to_ascii_lowercase();
        if tag_lower == "disabled" {
            return CleanedModLine::DisabledMod;
        }
        if !is_known_pob_mod_tag(&tag_lower) {
            break;
        }
        if is_italic_pob_mod_tag(&tag_lower) {
            is_italic_kind = true;
        }
        s = s[close_idx + 1..].trim_start();
    }

    loop {
        let trimmed = s.trim_end();
        if !trimmed.ends_with(')') {
            break;
        }
        let Some(open_idx) = trimmed.rfind('(') else {
            break;
        };
        if open_idx == 0
            || !trimmed[..open_idx]
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace)
        {
            break;
        }
        let flag = &trimmed[open_idx + 1..trimmed.len() - 1];
        let flag_lower = flag.to_ascii_lowercase();
        if !is_known_clipboard_line_flag(&flag_lower) {
            break;
        }
        if is_italic_pob_mod_tag(&flag_lower) {
            is_italic_kind = true;
        }
        s = trimmed[..open_idx].trim_end();
    }

    let without_escapes = strip_pob_color_escapes(s);
    let cleaned = strip_braces(without_escapes.trim());
    if cleaned.is_empty() {
        CleanedModLine::SkipHeader
    } else {
        CleanedModLine::Active {
            is_italic: is_italic_kind,
            text: cleaned,
        }
    }
}

fn strip_pob_color_escapes(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'^' {
            if i + 7 < bytes.len()
                && bytes[i + 1] == b'x'
                && bytes[i + 2..i + 8].iter().all(|b| b.is_ascii_hexdigit())
            {
                i += 8;
                continue;
            }
            if i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() {
                i += 2;
                continue;
            }
        }
        if let Some(ch) = s[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn is_item_header_metadata_line(line: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "Item Class:",
        "Rarity:",
        "Unique ID:",
        "Base Type Id:",
        "Item Level:",
        "LevelReq:",
        "Level:",
        "Requirements:",
        "Requires:",
        "Requires Level ",
        "Requires Class ",
        "Str:",
        "Dex:",
        "Int:",
        "Strength:",
        "Dexterity:",
        "Intelligence:",
        "Quality:",
        "Quality (",
        "Armour:",
        "Evasion Rating:",
        "Evasion:",
        "Energy Shield:",
        "Ward:",
        "Runic Ward:",
        "Block:",
        "Block chance:",
        "Chance to Block:",
        "Physical Damage:",
        "Elemental Damage:",
        "Chaos Damage:",
        "Fire Damage:",
        "Cold Damage:",
        "Lightning Damage:",
        "Critical Hit Chance:",
        "Critical Strike Chance:",
        "Critical Hit Range:",
        "Attacks per Second:",
        "Reload Time:",
        "Weapon Range:",
        "Spirit:",
        "Sockets:",
        "Rune:",
        "Charm Slots:",
        "Radius:",
        "Limited to:",
        "Memory Strands:",
        "Talisman Tier:",
        "Variant:",
        "Base Variant:",
        "Version:",
        "Selected Variant:",
        "Selected Version:",
        "Selected Base Variant:",
        "Selected Variant Group:",
        "Has Alt Variant:",
        "Selected Alt Variant:",
        "Has Alt Variant Two:",
        "Selected Alt Variant Two:",
        "Has Alt Variant Three:",
        "Selected Alt Variant Three:",
        "Has Alt Variant Four:",
        "Selected Alt Variant Four:",
        "Has Alt Variant Five:",
        "Selected Alt Variant Five:",
        "Allow Duplicate Variants:",
        "Catalyst:",
        "CatalystQuality:",
        "Prefix:",
        "Prefixes:",
        "Suffix:",
        "Suffixes:",
        "Crafted:",
        "Implicit:",
        "League:",
        "Source:",
        "Upgrade:",
        "Unreleased:",
        "Note:",
    ];
    if line == "--------" || PREFIXES.iter().any(|p| line.starts_with(p)) {
        return true;
    }
    if let Some(rest) = line.strip_prefix("Requires ")
        && rest.chars().next().is_some_and(|c| c.is_ascii_digit())
    {
        return true;
    }
    if let Some(rest) = line.strip_prefix("Lasts ")
        && rest.chars().next().is_some_and(|c| c.is_ascii_digit())
        && rest.contains(" Second")
    {
        return true;
    }
    if let Some(rest) = line.strip_prefix("Recovers ")
        && rest.chars().next().is_some_and(|c| c.is_ascii_digit())
        && rest.contains(" over ")
        && rest.contains(" Second")
    {
        return true;
    }
    if let Some(rest) = line.strip_prefix("Consumes ")
        && rest.chars().next().is_some_and(|c| c.is_ascii_digit())
        && rest.contains(" of ")
        && rest.ends_with(" Charges on use")
    {
        return true;
    }
    if let Some(rest) = line.strip_prefix("Currently has ")
        && rest.chars().next().is_some_and(|c| c.is_ascii_digit())
        && rest.ends_with(" Charges")
    {
        return true;
    }
    matches!(
        line,
        "Corrupted"
            | "Twice Corrupted"
            | "Mirrored"
            | "Unidentified"
            | "Sanctified"
            | "Desecrated Prefix"
            | "Desecrated Suffix"
            | "Synthesised Item"
            | "Split"
            | "Foil Unique"
            | "Scourged"
            | "Shaper Item"
            | "Elder Item"
            | "Warlord Item"
            | "Hunter Item"
            | "Crusader Item"
            | "Redeemer Item"
            | "Searing Exarch Item"
            | "Eater of Worlds Item"
    )
}

pub(crate) fn parse_item_text(raw: &str) -> ParsedItemText {
    let mut rarity = String::new();
    let mut unidentified = false;
    let mut name_lines: Vec<String> = Vec::new();
    let mut implicits: Vec<String> = Vec::new();
    let mut explicits: Vec<String> = Vec::new();

    let mut in_mods = false;
    let mut remaining_implicits: usize = 0;

    for raw_line in raw.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if starts_with_ascii_ci(line, "rarity:") {
            rarity = line["rarity:".len()..].trim().to_ascii_uppercase();
            continue;
        }
        if starts_with_ascii_ci(line, "item class:") {
            continue;
        }
        if line.eq_ignore_ascii_case("unidentified") {
            unidentified = true;
            in_mods = true;
            continue;
        }
        if let Some(rest) = line.strip_prefix("Implicits:") {
            remaining_implicits = rest.trim().parse::<usize>().unwrap_or(0);
            in_mods = true;
            continue;
        }

        if !in_mods {
            if is_item_header_metadata_line(line) {
                if !name_lines.is_empty() {
                    in_mods = true;
                }
                continue;
            }
            if name_lines.len() < 2
                && !(rarity == "NORMAL" && name_lines.len() == 1)
                && !(rarity == "MAGIC" && name_lines.len() == 1)
            {
                name_lines.push(line.to_string());
                continue;
            }
            in_mods = true;
        }

        if is_item_header_metadata_line(line) {
            continue;
        }

        match clean_pob_mod_line(line) {
            CleanedModLine::SkipHeader => continue,
            CleanedModLine::DisabledMod => {
                remaining_implicits = remaining_implicits.saturating_sub(1);
                continue;
            }
            CleanedModLine::Active { is_italic, text } => {
                if remaining_implicits > 0 {
                    remaining_implicits -= 1;
                    implicits.push(text);
                } else if is_italic {
                    implicits.push(text);
                } else {
                    explicits.push(text);
                }
            }
        }
    }

    let (title, base_name) = match name_lines.len() {
        0 => (None, None),
        1 => (None, Some(name_lines[0].clone())),
        _ => (Some(name_lines[0].clone()), Some(name_lines[1].clone())),
    };

    ParsedItemText {
        rarity,
        unidentified,
        title,
        base_name,
        implicits,
        explicits,
    }
}

fn rarity_rgb_tag(rarity: &str) -> &'static str {
    match rarity {
        "MAGIC" => "<rgb(136, 136, 255)>",
        "RARE" => "<rgb(255, 255, 119)>",
        "UNIQUE" => "<rgb(175, 96, 37)>",
        "RELIC" => "<rgb(96, 192, 96)>",
        _ => "<rgb(200, 200, 200)>",
    }
}

/// Format an item's `additional_text` using PoE 2 short markup tags (`<b>{...}`, `<i>{...}`,
/// `<rgb(R, G, B)>{...}`) with all stray braces stripped (§2.6, §6.7).
pub fn format_item_additional_text(item: &ItemSpec, slot_runes: &[String]) -> String {
    let parsed = parse_item_text(&item.raw);
    format_parsed_item_additional_text(item, &parsed, slot_runes)
}

pub(crate) fn format_parsed_item_additional_text(
    item: &ItemSpec,
    parsed: &ParsedItemText,
    slot_runes: &[String],
) -> String {
    let mut parts: Vec<String> = Vec::new();

    let color_tag = rarity_rgb_tag(&parsed.rarity);
    let header_name = match (&parsed.title, &parsed.base_name) {
        (Some(t), Some(b)) => format!("{}\n{}", strip_braces(t), strip_braces(b)),
        (Some(t), None) => strip_braces(t),
        (None, Some(b)) => strip_braces(b),
        (None, None) => strip_braces(&item.key),
    };
    parts.push(format!("{color_tag}{{<b>{{{header_name}}}}}"));

    if let Some(note) = item
        .note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let sanitized = sanitize_note_preserving_markup(note);
        if !sanitized.is_empty() {
            parts.push(format!("<i>{{{sanitized}}}"));
        }
    }

    for rune in slot_runes {
        let cleaned = strip_braces(rune.trim());
        if !cleaned.is_empty() {
            parts.push(format!("<rgb(184, 218, 241)>{{<i>{{Rune: {cleaned}}}}}"));
        }
    }

    for imp in &parsed.implicits {
        parts.push(format!("<rgb(184, 218, 241)>{{<i>{{{imp}}}}}"));
    }

    for exp in &parsed.explicits {
        parts.push(format!("<rgb(136, 136, 255)>{{{exp}}}"));
    }

    parts.join("\n")
}
