use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use serde::{Deserialize, Serialize};

use crate::buildspec::decode_share_code;

pub const MAX_ITEM_CLIPBOARD_BYTES: usize = 16_384;
pub const MIN_SHARE_CODE_BYTES: usize = 80;
pub const MAX_SHARE_CODE_BYTES: usize = 200_000;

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

/// Lightweight build metadata extracted from a decoded PoB2 share code without invoking PoB2.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareCodePreview {
    pub class: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ascendancy: Option<String>,
    pub level: u8,
    pub passive_count: usize,
}

/// Classified clipboard content emitted by the companion clipboard watcher.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipboardPayload {
    Poe2Item(String),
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
        let max_lines = if matches!(rarity.as_deref(), Some("normal" | "magic")) {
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

/// Detect whether `text` looks like a PoE 2 in-game Ctrl+C item or a PoB2 item block.
pub fn is_poe2_item_clipboard(text: &str) -> bool {
    let stripped = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = stripped
        .split(['\n', '\r'])
        .map(str::trim)
        .filter(|l| !l.is_empty());

    let Some(first) = lines.next() else {
        return false;
    };
    let Some(second) = lines.next() else {
        return false;
    };
    if first.starts_with('<') || first.starts_with('{') || first.starts_with('[') {
        return false;
    }

    if starts_with_ascii_ci(first, "item class:") {
        return starts_with_ascii_ci(second, "rarity:")
            || lines
                .next()
                .is_some_and(|third| starts_with_ascii_ci(third, "rarity:"));
    }
    starts_with_ascii_ci(first, "rarity:") && !starts_with_ascii_ci(second, "rarity:")
}

/// Strictly classify clipboard text into a PoE 2 item, a decoded PoB2 share code with preview
/// metadata, or [`ClipboardPayload::Ignored`].
pub fn classify_clipboard_payload(source_app: Option<&str>, text: &str) -> ClipboardPayload {
    let stripped = text.strip_prefix('\u{feff}').unwrap_or(text);
    if stripped.trim().is_empty() {
        return ClipboardPayload::Ignored;
    }

    let allow_pob2_block = source_app.is_none_or(is_pob2_process);
    if is_strict_poe2_item(stripped, allow_pob2_block) {
        return ClipboardPayload::Poe2Item(stripped.to_string());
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

fn extract_valid_rarity(line: &str) -> Option<&str> {
    if !starts_with_ascii_ci(line, "rarity:") {
        return None;
    }
    let value = line["rarity:".len()..].trim();
    VALID_POE2_RARITIES
        .iter()
        .copied()
        .find(|valid| valid.eq_ignore_ascii_case(value))
}

fn is_section_separator(line: &str) -> bool {
    line.len() >= 8 && line.bytes().all(|b| b == b'-')
}

fn is_strict_poe2_item(stripped: &str, allow_pob2_block: bool) -> bool {
    if stripped.len() > MAX_ITEM_CLIPBOARD_BYTES || contains_url_scheme(stripped) {
        return false;
    }

    let mut lines = stripped
        .split(['\n', '\r'])
        .map(str::trim)
        .filter(|l| !l.is_empty());

    let Some(first) = lines.next() else {
        return false;
    };
    let Some(second) = lines.next() else {
        return false;
    };
    if first.starts_with('<') || first.starts_with('{') || first.starts_with('[') {
        return false;
    }

    if starts_with_ascii_ci(first, "item class:") {
        let class_val = first["item class:".len()..].trim();
        if class_val.is_empty() {
            return false;
        }
        let has_valid_rarity = extract_valid_rarity(second).is_some()
            || lines
                .next()
                .is_some_and(|third| extract_valid_rarity(third).is_some());
        if !has_valid_rarity {
            return false;
        }
        return lines.any(is_section_separator);
    }

    allow_pob2_block
        && extract_valid_rarity(first).is_some()
        && !starts_with_ascii_ci(second, "rarity:")
        && !second.starts_with('<')
        && !second.starts_with('{')
        && !second.starts_with('[')
}

fn is_single_token_base64url(token: &str) -> bool {
    if !(MIN_SHARE_CODE_BYTES..=MAX_SHARE_CODE_BYTES).contains(&token.len()) {
        return false;
    }
    let unpadded = token.trim_end_matches('=');
    let pad_len = token.len() - unpadded.len();
    if pad_len > 2 || (pad_len > 0 && !token.len().is_multiple_of(4)) {
        return false;
    }
    !unpadded.is_empty()
        && unpadded
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn try_decode_pob2_share_code(stripped: &str) -> Option<(String, ShareCodePreview)> {
    let token = stripped.trim();
    if !is_single_token_base64url(token) {
        return None;
    }
    let xml = decode_share_code(token).ok()?;
    let preview = parse_share_code_preview_xml(&xml)?;
    Some((token.to_string(), preview))
}

/// Extract class, ascendancy, level, and active passive count from decoded `<PathOfBuilding2>` XML.
pub fn parse_share_code_preview_xml(xml: &str) -> Option<ShareCodePreview> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut saw_root = false;
    let mut saw_build = false;
    let mut class = String::new();
    let mut ascendancy: Option<String> = None;
    let mut level: u8 = 1;
    let mut in_tree = false;
    let mut active_spec_idx: usize = 1;
    let mut spec_counts: Vec<usize> = Vec::new();
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => {
                let name = e.name();
                let tag = name.as_ref();
                if !saw_root {
                    if tag != b"PathOfBuilding2" {
                        return None;
                    }
                    saw_root = true;
                } else if tag == b"Build" && !saw_build {
                    saw_build = true;
                    extract_build_attrs(e, &mut class, &mut ascendancy, &mut level);
                } else if tag == b"Tree" {
                    in_tree = true;
                    active_spec_idx = extract_active_spec_index(e).unwrap_or(1);
                } else if in_tree && tag == b"Spec" {
                    spec_counts.push(extract_spec_node_count(e));
                }
            }
            Ok(Event::Empty(ref e)) => {
                let name = e.name();
                let tag = name.as_ref();
                if !saw_root {
                    return None;
                }
                if tag == b"Build" && !saw_build {
                    saw_build = true;
                    extract_build_attrs(e, &mut class, &mut ascendancy, &mut level);
                } else if in_tree && tag == b"Spec" {
                    spec_counts.push(extract_spec_node_count(e));
                }
            }
            Ok(Event::End(ref e)) => {
                if e.name().as_ref() == b"Tree" {
                    in_tree = false;
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => return None,
            _ => {}
        }
        buf.clear();
    }

    if !saw_root || !saw_build || class.is_empty() {
        return None;
    }

    let passive_count = active_spec_idx
        .checked_sub(1)
        .and_then(|idx| spec_counts.get(idx).copied())
        .or_else(|| spec_counts.first().copied())
        .unwrap_or(0);

    Some(ShareCodePreview {
        class,
        ascendancy,
        level,
        passive_count,
    })
}

fn extract_build_attrs(
    elem: &BytesStart<'_>,
    class: &mut String,
    ascendancy: &mut Option<String>,
    level: &mut u8,
) {
    for attr in elem.attributes().flatten() {
        let Ok(val) = attr.unescape_value() else {
            continue;
        };
        let trimmed = val.trim();
        match attr.key.as_ref() {
            b"className" => {
                if !trimmed.is_empty() {
                    *class = trimmed.to_string();
                }
            }
            b"ascendClassName" => {
                if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("none") {
                    *ascendancy = Some(trimmed.to_string());
                }
            }
            b"level" => {
                if let Ok(parsed) = trimmed.parse::<u8>()
                    && (1..=100).contains(&parsed)
                {
                    *level = parsed;
                }
            }
            _ => {}
        }
    }
}

fn extract_active_spec_index(elem: &BytesStart<'_>) -> Option<usize> {
    for attr in elem.attributes().flatten() {
        if attr.key.as_ref() == b"activeSpec"
            && let Ok(val) = attr.unescape_value()
            && let Ok(idx) = val.trim().parse::<usize>()
        {
            return Some(idx.max(1));
        }
    }
    None
}

fn extract_spec_node_count(elem: &BytesStart<'_>) -> usize {
    for attr in elem.attributes().flatten() {
        if attr.key.as_ref() == b"nodes"
            && let Ok(val) = attr.unescape_value()
        {
            return val
                .split(',')
                .map(str::trim)
                .filter(|seg| !seg.is_empty() && seg.parse::<u32>().is_ok())
                .count();
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_poe2_item_clipboard_handles_variants_without_allocating_lines() {
        assert!(is_poe2_item_clipboard(
            "\u{feff}Item Class: Helmets\r\nRarity: Rare\r\nEclipse Visage\r\n"
        ));
        assert!(is_poe2_item_clipboard(
            "ITEM CLASS: Body Armours\rSome Extra Line\rRARITY: UNIQUE\rKaom's Heart"
        ));
        assert!(is_poe2_item_clipboard("Rarity: MAGIC\nSapphire Jewel"));
        assert!(!is_poe2_item_clipboard("Rarity: Rare\nRarity: Rare"));
        assert!(!is_poe2_item_clipboard("Item Class: Helmets"));
        assert!(!is_poe2_item_clipboard("<PathOfBuilding2>\nRarity: Rare"));
        assert!(!is_poe2_item_clipboard(
            "{\"Item Class\": \"Helmets\"}\nRarity: Rare"
        ));
        assert!(!is_poe2_item_clipboard("   \r\n\t  "));
    }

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
