use std::path::PathBuf;

use anyhow::{Result, anyhow};

use crate::config::WorkspacePaths;

use super::store::{
    CharacterProfile, DEFAULT_ACTIVE_SPEC, ResolvedSpecTarget, character_dir, resolve_spec_target,
};

pub const LIVE_SPEC: &str = "live.toml";

/// Spec file that live co-pilot checks (item verdicts, death recaps) evaluate against: the last
/// imported `live.toml` snapshot when one exists, otherwise the profile's `active_spec`.
pub fn live_spec_path(paths: &WorkspacePaths, profile: &CharacterProfile) -> Result<PathBuf> {
    let dir = character_dir(paths, &profile.slug)?;
    [LIVE_SPEC, profile.active_spec.as_str(), DEFAULT_ACTIVE_SPEC]
        .into_iter()
        .map(|rel| dir.join(rel))
        .find(|path| path.is_file())
        .ok_or_else(|| anyhow!("character '{}' has no spec file", profile.slug))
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
