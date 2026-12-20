use serde::{Deserialize, Serialize};

use super::clipboard_share::try_decode_pob2_share_code;
pub use super::clipboard_share::{
    MAX_SHARE_CODE_BYTES, MIN_SHARE_CODE_BYTES, ShareCodePreview, parse_share_code_preview_xml,
};

pub const MAX_ITEM_CLIPBOARD_BYTES: usize = 16_384;

pub const ALLOWED_CLIPBOARD_PROCESSES: &[&str] = &[
    "PathOfExileSteam",
    "PathOfExile",
    "PathOfExile_x64Steam",
    "PathOfExile_x64",
    "PathOfExileClient",
    "Path of Building",
    "PathOfBuilding",
    "Path of Building-PoE2",
];

pub const VALID_POE2_RARITIES: &[&str] = &["normal", "magic", "rare", "unique", "relic"];

/// Classified clipboard content emitted by the companion clipboard watcher and unified inspector.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipboardPayload {
    Poe2Item(String),
    Waystone(String),
    PrecursorTablet(String),
    Gem(String),
    UncutGem(String),
    Socketable(String),
    Pob2ShareCode {
        code: String,
        preview: ShareCodePreview,
    },
    Ignored,
}

pub(crate) fn extract_item_header_lines(raw: &str) -> (Option<String>, Vec<String>) {
    let mut rarity: Option<String> = None;
    let mut names = Vec::new();
    for line in raw
        .split(['\n', '\r'])
        .map(str::trim)
        .filter(|l| !l.is_empty())
    {
        if starts_with_ascii_ci(line, "item class:") {
            continue;
        }
        if starts_with_ascii_ci(line, "rarity:") {
            let val = line["rarity:".len()..].trim();
            if !val.is_empty() {
                rarity = Some(val.to_ascii_lowercase());
            }
            continue;
        }
        if line.starts_with("--------")
            || starts_with_ascii_ci(line, "implicits:")
            || starts_with_ascii_ci(line, "quality:")
            || starts_with_ascii_ci(line, "levelreq:")
            || starts_with_ascii_ci(line, "requires:")
            || starts_with_ascii_ci(line, "requirements:")
            || starts_with_ascii_ci(line, "item level:")
            || starts_with_ascii_ci(line, "unique id:")
            || starts_with_ascii_ci(line, "base type id:")
            || starts_with_ascii_ci(line, "variant:")
            || starts_with_ascii_ci(line, "selected variant:")
            || starts_with_ascii_ci(line, "sockets:")
            || starts_with_ascii_ci(line, "radius:")
            || starts_with_ascii_ci(line, "limited to:")
            || starts_with_ascii_ci(line, "crafted:")
        {
            break;
        }
        names.push(line.to_string());
        let max_lines = if matches!(
            rarity.as_deref(),
            Some("normal" | "magic" | "gem" | "currency")
        ) {
            1
        } else {
            2
        };
        if names.len() >= max_lines {
            break;
        }
    }
    (rarity, names)
}

pub fn starts_with_ascii_ci(s: &str, prefix: &str) -> bool {
    s.as_bytes()
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
}

pub(crate) fn strip_prefix_ascii_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    starts_with_ascii_ci(s, prefix).then(|| s[prefix.len()..].trim())
}

pub(crate) fn parse_first_u32(s: &str) -> Option<u32> {
    let start = s.find(|c: char| c.is_ascii_digit())?;
    s[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse::<u32>()
        .ok()
}

/// Check whether `proc_name` matches a known PoE 2 game client or Path of Building process.
pub fn is_allowed_clipboard_process(proc_name: &str) -> bool {
    let trimmed = proc_name.trim();
    !trimmed.is_empty()
        && ALLOWED_CLIPBOARD_PROCESSES
            .iter()
            .any(|allowed| allowed.eq_ignore_ascii_case(trimmed))
}

/// Check whether `proc_name` identifies a Path of Building desktop process.
pub fn is_pob2_process(proc_name: &str) -> bool {
    let compact = proc_name.replace(' ', "").to_ascii_lowercase();
    compact.starts_with("pathofbuilding") && is_allowed_clipboard_process(proc_name)
}

/// Strictly classify clipboard text into an equippable PoE 2 item, Waystone, Precursor Tablet,
/// cut Skill/Support/Spirit Gem, Uncut Gem, Socketable (Rune/Soul Core/Idol), decoded PoB2 share
/// code with preview metadata, or [`ClipboardPayload::Ignored`].
pub fn classify_clipboard_payload(source_app: Option<&str>, text: &str) -> ClipboardPayload {
    let stripped = text.strip_prefix('\u{feff}').unwrap_or(text);
    if stripped.trim().is_empty() {
        return ClipboardPayload::Ignored;
    }

    let allow_pob2_block = source_app.is_none_or(is_pob2_process);
    if let Some(classified) = classify_structured_poe2_payload(stripped, allow_pob2_block) {
        return classified;
    }

    if let Some((code, preview)) = try_decode_pob2_share_code(stripped) {
        return ClipboardPayload::Pob2ShareCode { code, preview };
    }

    ClipboardPayload::Ignored
}

fn contains_url_scheme(text: &str) -> bool {
    text.char_indices().any(|(idx, _)| {
        starts_with_ascii_ci(&text[idx..], "http://")
            || starts_with_ascii_ci(&text[idx..], "https://")
    })
}

fn extract_rarity_value(line: &str) -> Option<&str> {
    strip_prefix_ascii_ci(line, "rarity:").filter(|v| !v.is_empty())
}

fn is_valid_item_rarity(val: &str) -> bool {
    VALID_POE2_RARITIES
        .iter()
        .any(|valid| valid.eq_ignore_ascii_case(val))
}

pub(crate) fn is_section_separator(line: &str) -> bool {
    line.len() >= 8 && line.bytes().all(|b| b == b'-')
}

pub(crate) fn is_equippable_item_class(class_val: &str) -> bool {
    let lower = class_val.trim().to_ascii_lowercase();
    let singular = lower.strip_suffix('s').unwrap_or(lower.as_str());
    matches!(
        lower.as_str(),
        "foci" | "quarterstaves" | "staves" | "warstaves" | "body armours" | "boots" | "gloves"
    ) || matches!(
        singular,
        "amulet"
            | "belt"
            | "body armour"
            | "boot"
            | "bow"
            | "buckler"
            | "charm"
            | "claw"
            | "crest shield"
            | "crossbow"
            | "dagger"
            | "fishing rod"
            | "flail"
            | "flask"
            | "focus"
            | "glove"
            | "helmet"
            | "hybrid flask"
            | "jewel"
            | "life flask"
            | "mana flask"
            | "one hand axe"
            | "one hand mace"
            | "one hand sword"
            | "prospero's coin"
            | "quarterstaff"
            | "quiver"
            | "ring"
            | "sceptre"
            | "shield"
            | "spear"
            | "staff"
            | "talisman"
            | "targe"
            | "thrusting one hand sword"
            | "time-lost jewel"
            | "timeless jewel"
            | "tower shield"
            | "transcendent arm"
            | "transcendent leg"
            | "transcendent limb"
            | "trap"
            | "trap tool"
            | "trinket"
            | "two hand axe"
            | "two hand mace"
            | "two hand sword"
            | "utility flask"
            | "wand"
            | "warstaff"
    )
}

fn is_uncut_gem_class(lower: &str) -> bool {
    matches!(
        lower,
        "uncut skill gem"
            | "uncut skill gems"
            | "uncut support gem"
            | "uncut support gems"
            | "uncut spirit gem"
            | "uncut spirit gems"
    )
}

fn is_cut_gem_class(lower: &str) -> bool {
    matches!(
        lower,
        "skill gem"
            | "skill gems"
            | "active skill gem"
            | "active skill gems"
            | "support gem"
            | "support gems"
            | "spirit gem"
            | "spirit gems"
            | "meta gem"
            | "meta gems"
    )
}

fn is_socketable_class(lower: &str) -> bool {
    matches!(lower, "socketable" | "socketables" | "augment" | "augments")
}

fn is_uncut_gem_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower.starts_with("uncut skill gem")
        || lower.starts_with("uncut support gem")
        || lower.starts_with("uncut spirit gem")
}

fn classify_structured_poe2_payload(
    stripped: &str,
    allow_pob2_block: bool,
) -> Option<ClipboardPayload> {
    if stripped.len() > MAX_ITEM_CLIPBOARD_BYTES || contains_url_scheme(stripped) {
        return None;
    }

    let lines: Vec<&str> = stripped
        .split(['\n', '\r'])
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.len() < 2 {
        return None;
    }

    let first = lines[0];
    let second = lines[1];
    if first.starts_with('<') || first.starts_with('{') || first.starts_with('[') {
        return None;
    }

    let has_separator = lines.iter().copied().any(is_section_separator);

    if starts_with_ascii_ci(first, "item class:") {
        let class_val = first["item class:".len()..].trim();
        if class_val.is_empty() {
            return None;
        }
        let class_lower = class_val.to_ascii_lowercase();
        let (rarity_idx, rarity_val) =
            extract_rarity_value(second)
                .map(|r| (1usize, r))
                .or_else(|| {
                    lines
                        .get(2)
                        .and_then(|l| extract_rarity_value(l))
                        .map(|r| (2usize, r))
                })?;
        let name_line = lines.get(rarity_idx + 1).copied().unwrap_or("");

        if matches!(class_lower.as_str(), "waystone" | "waystones") {
            return (is_valid_item_rarity(rarity_val) && has_separator)
                .then(|| ClipboardPayload::Waystone(stripped.to_string()));
        }

        if matches!(
            class_lower.as_str(),
            "tablet" | "tablets" | "precursor tablet" | "precursor tablets"
        ) {
            return (is_valid_item_rarity(rarity_val) && has_separator)
                .then(|| ClipboardPayload::PrecursorTablet(stripped.to_string()));
        }

        if is_uncut_gem_class(&class_lower) {
            let valid_rarity = rarity_val.eq_ignore_ascii_case("currency")
                || rarity_val.eq_ignore_ascii_case("normal")
                || rarity_val.eq_ignore_ascii_case("gem");
            let has_level_or_sep = has_separator
                || lines.iter().any(|l| {
                    starts_with_ascii_ci(l, "level:")
                        || starts_with_ascii_ci(l, "tier:")
                        || starts_with_ascii_ci(l, "gem level:")
                });
            return (valid_rarity && has_level_or_sep)
                .then(|| ClipboardPayload::UncutGem(stripped.to_string()));
        }

        if matches!(class_lower.as_str(), "currency" | "stackable currency")
            && (rarity_val.eq_ignore_ascii_case("currency")
                || rarity_val.eq_ignore_ascii_case("normal"))
            && is_uncut_gem_name(name_line)
        {
            return has_separator.then(|| ClipboardPayload::UncutGem(stripped.to_string()));
        }

        if is_cut_gem_class(&class_lower) || rarity_val.eq_ignore_ascii_case("gem") {
            let valid_rarity = rarity_val.eq_ignore_ascii_case("gem")
                || rarity_val.eq_ignore_ascii_case("normal")
                || rarity_val.eq_ignore_ascii_case("unique");
            return (valid_rarity && has_separator)
                .then(|| ClipboardPayload::Gem(stripped.to_string()));
        }

        if is_socketable_class(&class_lower) {
            let valid_rarity = rarity_val.eq_ignore_ascii_case("currency")
                || rarity_val.eq_ignore_ascii_case("normal");
            return (valid_rarity && has_separator)
                .then(|| ClipboardPayload::Socketable(stripped.to_string()));
        }

        if is_equippable_item_class(class_val) && is_valid_item_rarity(rarity_val) && has_separator
        {
            return Some(ClipboardPayload::Poe2Item(stripped.to_string()));
        }

        return None;
    }

    if let Some(rarity_val) = extract_rarity_value(first) {
        if starts_with_ascii_ci(second, "rarity:")
            || second.starts_with('<')
            || second.starts_with('{')
            || second.starts_with('[')
        {
            return None;
        }
        if rarity_val.eq_ignore_ascii_case("gem") {
            let has_gem_marker = lines.iter().skip(2).any(|l| {
                starts_with_ascii_ci(l, "level:")
                    || starts_with_ascii_ci(l, "gem level:")
                    || starts_with_ascii_ci(l, "tier:")
                    || starts_with_ascii_ci(l, "requirements:")
                    || starts_with_ascii_ci(l, "requires:")
                    || starts_with_ascii_ci(l, "cost multiplier:")
                    || starts_with_ascii_ci(l, "reservation:")
            });
            if has_separator && has_gem_marker {
                return Some(ClipboardPayload::Gem(stripped.to_string()));
            }
            return None;
        }
        if allow_pob2_block && is_valid_item_rarity(rarity_val) {
            return Some(ClipboardPayload::Poe2Item(stripped.to_string()));
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contains_url_scheme_handles_multibyte_utf8_without_panicking() {
        assert!(!contains_url_scheme("Éclipse — Sécrétions de Wraeclast"));
        assert!(contains_url_scheme(
            "Éclipse — https://poe2db.tw/item/example"
        ));
        assert!(contains_url_scheme("—HTTP://example.com"));
        let item_utf8 = "Item Class: Helmets\nRarity: Rare\nÉclipse — Visage\n--------\n+50 Life";
        assert!(matches!(
            classify_clipboard_payload(Some("PathOfExile"), item_utf8),
            ClipboardPayload::Poe2Item(_)
        ));
    }
}
