use crate::buildspec::BuildSpec;

use super::clipboard_filter::{extract_item_header_lines, starts_with_ascii_ci};
use super::item_eval::ItemEvalReport;

const LEVEL_REQUIREMENT_PREFIX: &str = "Requires Level";

pub(super) fn extract_item_class_header(raw: &str) -> Option<String> {
    let line = raw.lines().map(str::trim).find(|l| !l.is_empty())?;
    if !starts_with_ascii_ci(line, "item class:") {
        return None;
    }
    let trimmed = line["item class:".len()..].trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

pub(super) fn display_name_from_header(raw: &str) -> String {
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

/// Warning for a build with no enabled skill group, where PoB2 can only compare the default attack.
pub(super) fn missing_skills_warning(spec: &BuildSpec) -> Option<String> {
    spec.skills.iter().all(|group| !group.enabled).then(|| {
        "build has no enabled skill group, so damage deltas only reflect the default attack; save a live snapshot from a PoB2 share code for real verdicts".to_string()
    })
}
