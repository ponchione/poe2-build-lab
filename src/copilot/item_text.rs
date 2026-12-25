use std::fs;
use std::io::{self, Read};
use std::path::Path;

use anyhow::{Context, Result, bail};

use crate::buildspec::BuildSpec;

use super::clipboard::read_windows_clipboard_raw;
use super::clipboard_filter::{
    extract_item_header_lines, is_section_separator, strip_prefix_ascii_ci,
};
use super::item_eval::{ItemEvalReport, ItemInputSource};

const LEVEL_REQUIREMENT_PREFIX: &str = "Requires Level";

/// Normalize line endings and leading UTF-8 BOM without modifying item syntax or parsing mods.
pub fn normalize_raw_item_text(raw: &str) -> Result<String> {
    let stripped = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let normalized = stripped.replace("\r\n", "\n").replace('\r', "\n");
    if normalized.trim().is_empty() {
        bail!("item text is empty; provide --item <file>, --clipboard, or pipe item text on stdin");
    }
    Ok(normalized)
}

/// Read raw item text from a file path (or stdin when `path` is `"-"`).
pub fn read_item_from_file(path: &Path) -> Result<(String, ItemInputSource)> {
    if path == Path::new("-") {
        return read_item_from_stdin();
    }
    let raw = fs::read_to_string(path)
        .with_context(|| format!("failed to read item file {}", path.display()))?;
    let normalized = normalize_raw_item_text(&raw)?;
    Ok((
        normalized,
        ItemInputSource::File {
            path: path.display().to_string(),
        },
    ))
}

/// Read raw item text from standard input.
pub fn read_item_from_stdin() -> Result<(String, ItemInputSource)> {
    let mut buf = String::new();
    io::stdin()
        .read_to_string(&mut buf)
        .context("failed to read item text from stdin")?;
    let normalized = normalize_raw_item_text(&buf)?;
    Ok((normalized, ItemInputSource::Stdin))
}

/// Read raw item text from the Windows clipboard via WSL2 interop (`powershell.exe -NoProfile Get-Clipboard`).
pub fn read_item_from_clipboard() -> Result<(String, ItemInputSource)> {
    let raw = read_windows_clipboard_raw().context(
        "failed to read Windows clipboard (pass --item <file> or pipe via stdin if outside WSL2)",
    )?;
    let normalized = normalize_raw_item_text(&raw).context(
        "Windows clipboard did not contain non-empty item text (copy an item in PoE 2 with Ctrl+C first)",
    )?;
    Ok((normalized, ItemInputSource::Clipboard))
}

pub(crate) fn extract_base_type(raw_text: &str) -> Option<String> {
    let (_rarity, header_lines) = extract_item_header_lines(raw_text);
    if header_lines.len() >= 2 {
        Some(header_lines[1].clone())
    } else {
        header_lines.into_iter().next()
    }
}

/// The non-empty lines of a copied block, trimmed, each with the number of `--------` separators
/// above it.
pub(super) fn section_lines(raw: &str) -> Vec<(usize, &str)> {
    let mut section = 0usize;
    let mut lines = Vec::new();
    for line in raw
        .strip_prefix('\u{feff}')
        .unwrap_or(raw)
        .split(['\n', '\r'])
        .map(str::trim)
        .filter(|l| !l.is_empty())
    {
        if is_section_separator(line) {
            section += 1;
        } else {
            lines.push((section, line));
        }
    }
    lines
}

/// The lines of a copied block above its first `--------` separator.
#[derive(Default)]
pub(super) struct BlockHeader {
    pub item_class: String,
    pub rarity: Option<String>,
    pub names: Vec<String>,
}

impl BlockHeader {
    pub(super) fn from_lines(lines: &[(usize, &str)]) -> Self {
        let mut header = Self::default();
        for &(_, line) in lines {
            if let Some(class) = strip_prefix_ascii_ci(line, "item class:") {
                header.item_class = class.to_ascii_lowercase();
            } else if let Some(rarity) = strip_prefix_ascii_ci(line, "rarity:") {
                if !rarity.is_empty() {
                    header.rarity = Some(rarity.to_string());
                }
            } else {
                header.names.push(line.to_string());
            }
        }
        header
    }

    pub(super) fn first_name_or(self, fallback: &str) -> String {
        self.names
            .into_iter()
            .next()
            .unwrap_or_else(|| fallback.to_string())
    }
}

/// Splits a copied block at its first separator into the header and the numbered lines below it.
pub(super) fn split_block(raw: &str) -> (BlockHeader, Vec<(usize, &str)>) {
    let mut lines = section_lines(raw);
    let body = lines.split_off(lines.partition_point(|&(section, _)| section == 0));
    (BlockHeader::from_lines(&lines), body)
}

pub(super) fn extract_item_class_header(raw: &str) -> Option<String> {
    let line = raw.lines().map(str::trim).find(|l| !l.is_empty())?;
    strip_prefix_ascii_ci(line, "item class:")
        .filter(|class| !class.is_empty())
        .map(str::to_string)
}

pub fn display_name_from_header(raw: &str) -> String {
    join_header_names(&extract_item_header_lines(raw).1, "Candidate Item")
}

/// An item's name line and base line joined for display, or `fallback` when it has neither.
pub(super) fn join_header_names(names: &[String], fallback: &str) -> String {
    match names {
        [] => fallback.to_string(),
        [only] => only.clone(),
        [name, base, ..] => format!("{name}, {base}"),
    }
}

/// Set the report's level-requirement warning for a wearer at `wearer_level`, replacing the one
/// left by an earlier call so live checks can re-apply it with the character's live level.
pub fn flag_level_requirement(report: &mut ItemEvalReport, wearer_level: u8) {
    report
        .warnings
        .retain(|warning| !warning.starts_with(LEVEL_REQUIREMENT_PREFIX));
    if report.level_requirement > wearer_level {
        report.warnings.push(format!(
            "{LEVEL_REQUIREMENT_PREFIX} {}; character is level {wearer_level}",
            report.level_requirement
        ));
    }
}

/// Whether copied item text is unidentified, and so has no modifiers to compare.
pub fn is_unidentified(raw: &str) -> bool {
    raw.lines()
        .any(|line| line.trim().eq_ignore_ascii_case("unidentified"))
}

/// Warning for a build with no enabled skill group, where PoB2 can only compare the default attack.
pub(super) fn missing_skills_warning(spec: &BuildSpec) -> Option<String> {
    spec.skills.iter().all(|group| !group.enabled).then(|| {
        "build has no enabled skill group, so damage deltas only reflect the default attack; save a live snapshot from a PoB2 share code for real verdicts".to_string()
    })
}
