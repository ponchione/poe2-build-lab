use std::path::{Component, Path};

use anyhow::{Context, Result, bail};

use crate::buildspec::{
    ASCENDANCIES_1_0, AscendancyInfo, CLASSES_1_0, ClassInfo, MilestoneContext, lookup_ascendancy,
    lookup_ascendancy_by_name, lookup_class,
};
use crate::config::WorkspacePaths;
use crate::guardrails::{GuardrailsFile, guardrails_profile_path};

pub fn resolve_playable_class(class_raw: &str) -> Result<&'static ClassInfo> {
    let trimmed = class_raw.trim();
    lookup_class(trimmed).ok_or_else(|| {
        anyhow::anyhow!(
            "unknown PoE 2 v1.0 class '{}' (playable classes: {})",
            trimmed,
            playable_class_names_csv()
        )
    })
}

pub(crate) fn lookup_ascendancy_any(raw: &str) -> Option<&'static AscendancyInfo> {
    lookup_ascendancy(raw)
        .or_else(|| {
            ASCENDANCIES_1_0
                .iter()
                .find(|a| a.internal_id.eq_ignore_ascii_case(raw))
        })
        .or_else(|| lookup_ascendancy_by_name(raw))
}

pub fn resolve_ascendancy_for_class(
    class_info: &ClassInfo,
    asc_raw: Option<&str>,
) -> Result<Option<&'static AscendancyInfo>> {
    let Some(raw) = non_empty_trimmed(asc_raw).filter(|r| !r.eq_ignore_ascii_case("none")) else {
        return Ok(None);
    };
    let asc = lookup_ascendancy_any(raw).ok_or_else(|| {
        let valid: Vec<&str> = ASCENDANCIES_1_0
            .iter()
            .filter(|a| a.class_name == class_info.name)
            .map(|a| a.display_name)
            .collect();
        anyhow::anyhow!(
            "unknown PoE 2 v1.0 ascendancy '{raw}' for class '{}' (available: {})",
            class_info.name,
            valid.join(", ")
        )
    })?;
    if asc.class_name != class_info.name {
        bail!(
            "ascendancy '{}' ({}) belongs to class '{}', not '{}'",
            asc.display_name,
            asc.internal_id,
            asc.class_name,
            class_info.name
        );
    }
    Ok(Some(asc))
}

pub(crate) fn playable_class_names_csv() -> String {
    CLASSES_1_0
        .iter()
        .map(|c| c.name)
        .collect::<Vec<_>>()
        .join(", ")
}

pub(crate) fn validate_level(level: u8) -> Result<()> {
    if !(1..=100).contains(&level) {
        bail!("invalid level {level}: must be within 1..=100");
    }
    Ok(())
}

pub(crate) fn validate_milestone_name(paths: &WorkspacePaths, milestone: &str) -> Result<String> {
    let trimmed = milestone.trim();
    if trimmed.is_empty() {
        bail!("milestone must not be empty");
    }
    let ctx = MilestoneContext::resolve_for_workspace(trimmed, Some(paths))
        .with_context(|| format!("invalid milestone '{trimmed}'"))?;
    Ok(ctx.name)
}

pub(crate) fn validate_guardrail_profile(paths: &WorkspacePaths, profile: &str) -> Result<String> {
    let trimmed = profile.trim();
    if trimmed.is_empty() {
        bail!("guardrail profile must not be empty");
    }
    let profile_path = guardrails_profile_path(paths);
    if profile_path.is_file() {
        let file = GuardrailsFile::load_from_workspace(paths)?;
        file.get(trimmed)?;
        return Ok(trimmed.to_string());
    }
    if matches!(trimmed, "balanced" | "relaxed" | "active") {
        Ok(trimmed.to_string())
    } else {
        bail!("unknown guardrail profile '{trimmed}' (expected balanced, relaxed, or active)");
    }
}

pub fn validate_active_spec_relpath(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("active_spec must not be empty");
    }
    if trimmed.contains('\\') || trimmed.starts_with('/') {
        bail!(
            "invalid active_spec '{trimmed}': must be a relative path within the character folder"
        );
    }
    let mut parts = Vec::new();
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(seg) if !seg.is_empty() => {
                parts.push(seg.to_string_lossy().into_owned())
            }
            _ => bail!("invalid active_spec '{trimmed}': must not contain '.' or '..' traversal"),
        }
    }
    if parts.is_empty() {
        bail!("invalid active_spec '{trimmed}'");
    }
    Ok(parts.join("/"))
}

pub(crate) fn normalize_tags(raw: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for tag in raw {
        let trimmed = tag.trim();
        if !trimmed.is_empty() && !out.iter().any(|existing: &String| existing == trimmed) {
            out.push(trimmed.to_string());
        }
    }
    out
}

pub(crate) fn non_empty_trimmed(opt: Option<&str>) -> Option<&str> {
    opt.map(str::trim).filter(|s| !s.is_empty())
}

const WINDOWS_RESERVED_NAMES: &[&str] = &[
    "con", "prn", "aux", "nul", "com0", "com1", "com2", "com3", "com4", "com5", "com6", "com7",
    "com8", "com9", "lpt0", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

pub(crate) fn is_windows_reserved_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    WINDOWS_RESERVED_NAMES
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(stem))
}
