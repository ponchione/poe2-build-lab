use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use serde::{Deserialize, Serialize};

use crate::buildspec::decode_share_code;

pub const MIN_SHARE_CODE_BYTES: usize = 80;
pub const MAX_SHARE_CODE_BYTES: usize = 200_000;

/// Lightweight build metadata extracted from a decoded PoB2 share code without invoking PoB2.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareCodePreview {
    pub class: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ascendancy: Option<String>,
    pub level: u8,
    pub passive_count: usize,
}

pub(crate) fn try_decode_pob2_share_code(stripped: &str) -> Option<(String, ShareCodePreview)> {
    let token = stripped.trim();
    if !is_single_token_base64url(token) {
        return None;
    }
    let xml = decode_share_code(token).ok()?;
    let preview = parse_share_code_preview_xml(&xml)?;
    Some((token.to_string(), preview))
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
