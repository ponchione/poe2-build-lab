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

/// Lines that end the name lines at the top of an item, in game text and in PoB2 text.
const HEADER_END_PREFIXES: &[&str] = &[
    "--------",
    "implicits:",
    "quality:",
    "levelreq:",
    "requires:",
    "requirements:",
    "item level:",
    "unique id:",
    "base type id:",
    "variant:",
    "selected variant:",
    "sockets:",
    "radius:",
    "limited to:",
    "crafted:",
];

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
        if starts_with_any(line, HEADER_END_PREFIXES) {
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
    !trimmed.is_empty() && is_any_of(trimmed, ALLOWED_CLIPBOARD_PROCESSES)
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

fn is_any_of(val: &str, allowed: &[&str]) -> bool {
    allowed.iter().any(|a| a.eq_ignore_ascii_case(val))
}

fn starts_with_any(line: &str, prefixes: &[&str]) -> bool {
    prefixes.iter().any(|p| starts_with_ascii_ci(line, p))
}

pub(super) fn is_section_separator(line: &str) -> bool {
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

    if let Some(class_val) = strip_prefix_ascii_ci(first, "item class:") {
        if class_val.is_empty() {
            return None;
        }
        let (rarity_idx, rarity_val) =
            (1..=2).find_map(|i| Some((i, extract_rarity_value(lines.get(i)?)?)))?;
        let name_line = lines.get(rarity_idx + 1).copied().unwrap_or("");
        let has_rarity = |allowed: &[&str]| is_any_of(rarity_val, allowed);
        let class = class_val.to_ascii_lowercase();
        let singular = class.strip_suffix('s').unwrap_or(&class);

        let (payload, valid): (fn(String) -> ClipboardPayload, bool) = match singular {
            "waystone" => (
                ClipboardPayload::Waystone,
                has_separator && has_rarity(VALID_POE2_RARITIES),
            ),
            "tablet" | "precursor tablet" => (
                ClipboardPayload::PrecursorTablet,
                has_separator && has_rarity(VALID_POE2_RARITIES),
            ),
            "uncut skill gem" | "uncut support gem" | "uncut spirit gem" => (
                ClipboardPayload::UncutGem,
                has_rarity(&["currency", "normal", "gem"])
                    && (has_separator
                        || lines
                            .iter()
                            .any(|l| starts_with_any(l, &["level:", "tier:", "gem level:"]))),
            ),
            _ if matches!(class.as_str(), "currency" | "stackable currency")
                && has_rarity(&["currency", "normal"])
                && is_uncut_gem_name(name_line) =>
            {
                (ClipboardPayload::UncutGem, has_separator)
            }
            "skill gem" | "active skill gem" | "support gem" | "spirit gem" | "meta gem" => (
                ClipboardPayload::Gem,
                has_separator && has_rarity(&["gem", "normal", "unique"]),
            ),
            _ if has_rarity(&["gem"]) => (ClipboardPayload::Gem, has_separator),
            "socketable" | "augment" => (
                ClipboardPayload::Socketable,
                has_separator && has_rarity(&["currency", "normal"]),
            ),
            _ => (
                ClipboardPayload::Poe2Item,
                has_separator
                    && is_equippable_item_class(class_val)
                    && has_rarity(VALID_POE2_RARITIES),
            ),
        };
        return valid.then(|| payload(stripped.to_string()));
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
                starts_with_any(
                    l,
                    &[
                        "level:",
                        "gem level:",
                        "tier:",
                        "requirements:",
                        "requires:",
                        "cost multiplier:",
                        "reservation:",
                    ],
                )
            });
            return (has_separator && has_gem_marker)
                .then(|| ClipboardPayload::Gem(stripped.to_string()));
        }
        if allow_pob2_block && is_any_of(rarity_val, VALID_POE2_RARITIES) {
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
