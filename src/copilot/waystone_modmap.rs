use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use serde::{Deserialize, Serialize};

use crate::config::WorkspacePaths;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModMapEntry {
    pub affix_name: String,
    pub tooltip_templates: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ModMapCatalog {
    entries: Vec<ModMapEntry>,
}

impl ModMapCatalog {
    /// Load and cache `ModMap.lua` affix definitions from `vendor/PathOfBuilding-PoE2/src/Data/ModMap.lua`.
    pub fn load_cached(paths: &WorkspacePaths) -> Arc<Self> {
        static CACHE: OnceLock<Mutex<HashMap<PathBuf, Arc<ModMapCatalog>>>> = OnceLock::new();
        let path = paths.pob2_src_dir().join("Data").join("ModMap.lua");
        let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        if let Ok(guard) = cache.lock()
            && let Some(hit) = guard.get(&path)
        {
            return Arc::clone(hit);
        }
        let parsed = Arc::new(Self::load_from_path(&path));
        if let Ok(mut guard) = cache.lock() {
            guard.insert(path, Arc::clone(&parsed));
        }
        parsed
    }

    pub fn load_from_path(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        Self::parse_lua(&raw)
    }

    pub fn parse_lua(lua: &str) -> Self {
        let mut entries = Vec::new();
        let mut in_affix_data = false;
        let mut current_affix: Option<String> = None;
        let mut current_templates: Vec<String> = Vec::new();

        for raw_line in lua.lines() {
            let trimmed = raw_line.trim();
            if !in_affix_data {
                if trimmed.starts_with("AffixData") && trimmed.contains('{') {
                    in_affix_data = true;
                }
                continue;
            }
            if trimmed == "}," && raw_line.starts_with("\t}") {
                if let Some(name) = current_affix.take()
                    && !current_templates.is_empty()
                {
                    entries.push(ModMapEntry {
                        affix_name: name,
                        tooltip_templates: std::mem::take(&mut current_templates),
                    });
                }
                break;
            }
            if raw_line.starts_with("\t\t[\"")
                && let Some(end_quote) = raw_line[4..].find("\"]")
            {
                if let Some(name) = current_affix.take()
                    && !current_templates.is_empty()
                {
                    entries.push(ModMapEntry {
                        affix_name: name,
                        tooltip_templates: std::mem::take(&mut current_templates),
                    });
                }
                let affix_name = raw_line[4..4 + end_quote].to_string();
                let comment_hint = raw_line
                    .split_once("-- ")
                    .map(|(_, c)| c.trim().to_string())
                    .filter(|c| !c.is_empty());
                current_affix = Some(affix_name);
                current_templates.clear();
                if let Some(hint) = comment_hint {
                    current_templates.push(hint);
                }
                continue;
            }
            if current_affix.is_some()
                && trimmed.starts_with("tooltipLines")
                && let Some(brace_start) = trimmed.find('{')
                && let Some(brace_end) = trimmed.rfind('}')
                && brace_end > brace_start
            {
                let inner = &trimmed[brace_start + 1..brace_end];
                for quoted in extract_lua_quoted_strings(inner) {
                    current_templates.push(quoted);
                }
            }
        }

        if let Some(name) = current_affix
            && !current_templates.is_empty()
        {
            entries.push(ModMapEntry {
                affix_name: name,
                tooltip_templates: current_templates,
            });
        }

        Self { entries }
    }

    pub fn entries(&self) -> &[ModMapEntry] {
        &self.entries
    }

    /// Match a normalized Waystone modifier line against loaded `ModMap.lua` affix templates.
    pub fn match_affix(&self, normalized_line: &str) -> Option<&str> {
        let target_skel = mod_line_skeleton(normalized_line);
        if target_skel.is_empty() {
            return None;
        }
        for entry in &self.entries {
            for tmpl in &entry.tooltip_templates {
                if mod_line_skeleton(tmpl) == target_skel {
                    return Some(entry.affix_name.as_str());
                }
            }
        }
        None
    }
}

fn extract_lua_quoted_strings(segment: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = segment.chars();
    while let Some(ch) = chars.next() {
        if ch == '"' {
            let mut buf = String::new();
            let mut escaped = false;
            for inner in chars.by_ref() {
                if escaped {
                    buf.push(inner);
                    escaped = false;
                } else if inner == '\\' {
                    escaped = true;
                } else if inner == '"' {
                    break;
                } else {
                    buf.push(inner);
                }
            }
            if !buf.is_empty() {
                out.push(buf);
            }
        }
    }
    out
}

pub(crate) fn is_numeric_range_token(inner: &str) -> bool {
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return false;
    }
    trimmed.bytes().all(|b| {
        b.is_ascii_digit()
            || matches!(
                b,
                b'-' | b'+' | b'.' | b' ' | b't' | b'o' | b'%' | b'\xE2' | b'\x80' | b'\x93'
            )
    }) && trimmed.bytes().any(|b| b.is_ascii_digit())
}

pub(crate) fn mod_line_skeleton(line: &str) -> String {
    let cleaned = line
        .replace("(%d to %d)", "#")
        .replace("%d", "#")
        .replace("%%", "%");
    let mut out = String::with_capacity(cleaned.len());
    let bytes = cleaned.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let ch = bytes[i] as char;
        if ch == '('
            && let Some(close_rel) = cleaned[i..].find(')')
        {
            let inner = &cleaned[i + 1..i + close_rel];
            if is_numeric_range_token(inner) {
                if !out.ends_with('#') {
                    out.push('#');
                }
                i += close_rel + 1;
                continue;
            }
        }
        if ch.is_ascii_digit()
            || ((ch == '+' || ch == '-')
                && i + 1 < bytes.len()
                && (bytes[i + 1] as char).is_ascii_digit())
        {
            while i < bytes.len()
                && ((bytes[i] as char).is_ascii_digit()
                    || bytes[i] == b'.'
                    || bytes[i] == b'+'
                    || bytes[i] == b'-')
            {
                i += 1;
            }
            if !out.ends_with('#') {
                out.push('#');
            }
            continue;
        }
        if ch.is_ascii_alphanumeric() || ch == '%' || ch == '#' {
            out.push(ch.to_ascii_lowercase());
        } else if ch.is_ascii_whitespace() && !out.ends_with(' ') && !out.is_empty() {
            out.push(' ');
        }
        i += 1;
    }
    out.trim().to_string()
}
