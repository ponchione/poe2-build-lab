use std::fs;
use std::io::{self, Read};
use std::path::Path;

use anyhow::{Context, Result, bail};

use crate::buildspec::BuildSpec;

use super::clipboard::read_windows_clipboard_raw;
use super::clipboard_filter::{extract_item_header_lines, starts_with_ascii_ci};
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

pub(super) fn extract_item_class_header(raw: &str) -> Option<String> {
    let line = raw.lines().map(str::trim).find(|l| !l.is_empty())?;
    if !starts_with_ascii_ci(line, "item class:") {
        return None;
    }
    let trimmed = line["item class:".len()..].trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

pub fn display_name_from_header(raw: &str) -> String {
    let names = extract_item_header_lines(raw).1;
    match names.len() {
        0 => "Candidate Item".to_string(),
        1 => names[0].clone(),
        _ => format!("{}, {}", names[0], names[1]),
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
