use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::config::WorkspacePaths;

use super::live_edit::{build_fresh_live_spec, live_spec_file_path, write_live_spec_atomic};
use super::profile::CharacterProfile;
use super::store::{ResolvedSpecTarget, resolve_spec_target};

pub const LIVE_SPEC: &str = "live.toml";

/// Returns `true` when `input` refers to a `live.*` spec file path (such as `builds/<slug>/live.toml`).
pub fn is_live_spec_path(input: &str) -> bool {
    let trimmed = input.trim();
    !trimmed.is_empty()
        && !trimmed.contains('\n')
        && !trimmed.contains('\r')
        && Path::new(trimmed)
            .file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("live"))
}

/// The character's `live.toml`, which every live check (overview, item verdicts, death recaps)
/// evaluates against. A character without one gets a fresh sheet (class start node, profile level,
/// no gear or gems) so live checks never silently fall back to the planned build.
pub fn live_spec_path(paths: &WorkspacePaths, profile: &CharacterProfile) -> Result<PathBuf> {
    let path = live_spec_file_path(paths, &profile.slug)?;
    if path.is_file() {
        return Ok(path);
    }
    let fresh = build_fresh_live_spec(profile, &profile.current_milestone)
        .with_context(|| format!("failed to start a live sheet for '{}'", profile.slug))?;
    write_live_spec_atomic(paths, &profile.slug, &fresh)
}

/// [`resolve_spec_target`] for live co-pilot commands: a character-resolved target points at
/// [`live_spec_path`] under the character's live milestone, while an explicit build input is
/// returned untouched.
pub fn resolve_live_spec_target(
    paths: &WorkspacePaths,
    explicit_input: Option<&str>,
    char_override: Option<&str>,
) -> Result<ResolvedSpecTarget> {
    let mut target = resolve_spec_target(paths, explicit_input, char_override)?;
    if let Some(profile) = &target.character {
        target.input = live_spec_path(paths, profile)?.display().to_string();
        target.default_milestone = Some(profile.current_milestone.clone());
    }
    Ok(target)
}
