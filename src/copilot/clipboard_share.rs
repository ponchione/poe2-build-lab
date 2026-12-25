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
            Ok(ev @ (Event::Start(_) | Event::Empty(_))) => {
                let is_start = matches!(ev, Event::Start(_));
                let (Event::Start(ref e) | Event::Empty(ref e)) = ev else {
                    unreachable!()
                };
                let name = e.name();
                let tag = name.as_ref();
                if !saw_root {
                    if !is_start || tag != b"PathOfBuilding2" {
                        return None;
                    }
                    saw_root = true;
                } else if tag == b"Build" && !saw_build {
                    saw_build = true;
                    class = attr_value(e, b"className").unwrap_or_default();
                    ascendancy = attr_value(e, b"ascendClassName")
                        .filter(|a| !a.is_empty() && !a.eq_ignore_ascii_case("none"));
                    level = attr_value(e, b"level")
                        .and_then(|l| l.parse().ok())
                        .filter(|l| (1..=100).contains(l))
                        .unwrap_or(1);
                } else if is_start && tag == b"Tree" {
                    in_tree = true;
                    active_spec_idx = attr_value(e, b"activeSpec")
                        .and_then(|idx| idx.parse::<usize>().ok())
                        .map_or(1, |idx| idx.max(1));
                } else if in_tree && tag == b"Spec" {
                    spec_counts.push(count_spec_nodes(e));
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

fn attr_value(elem: &BytesStart<'_>, key: &[u8]) -> Option<String> {
    let attr = elem
        .attributes()
        .flatten()
        .find(|a| a.key.as_ref() == key)?;
    Some(attr.unescape_value().ok()?.trim().to_string())
}

fn count_spec_nodes(elem: &BytesStart<'_>) -> usize {
    attr_value(elem, b"nodes").map_or(0, |nodes| {
        nodes
            .split(',')
            .filter(|seg| seg.trim().parse::<u32>().is_ok())
            .count()
    })
}
