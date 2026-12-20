use std::path::Path;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::config::WorkspacePaths;

use super::profile::CharacterProfile;
use super::store::{count_character_history, list_character_profiles};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CharacterSummary {
    pub slug: String,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_game_name: Option<String>,
    pub class: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ascendancy: Option<String>,
    pub league: String,
    pub current_level: u8,
    pub current_milestone: String,
    pub guardrail_profile: String,
    pub active_spec: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    pub archived: bool,
    pub active: bool,
    pub has_planned_spec: bool,
    pub snapshot_count: usize,
    pub death_count: usize,
    pub loot_eval_count: usize,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CharacterListReport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_slug: Option<String>,
    pub characters: Vec<CharacterSummary>,
}

/// List all character profiles under `builds/*/character.toml` along with the active slug,
/// reading each `character.toml` at most once.
pub fn list_characters_report(
    paths: &WorkspacePaths,
    include_archived: bool,
) -> Result<CharacterListReport> {
    let (active_slug, profiles) = list_character_profiles(paths, include_archived)?;
    let builds_dir = paths.builds_dir();
    let characters = profiles
        .into_iter()
        .map(|profile| {
            let is_active = active_slug.as_deref() == Some(profile.slug.as_str());
            let path = builds_dir.join(&profile.slug);
            summarize_profile(&path, profile, is_active)
        })
        .collect();
    Ok(CharacterListReport {
        active_slug,
        characters,
    })
}

/// List all character profiles under `builds/*/character.toml`, sorted deterministically by slug.
pub fn list_characters(
    paths: &WorkspacePaths,
    include_archived: bool,
) -> Result<Vec<CharacterSummary>> {
    Ok(list_characters_report(paths, include_archived)?.characters)
}

fn summarize_profile(char_dir: &Path, profile: CharacterProfile, active: bool) -> CharacterSummary {
    let (snapshot_count, death_count, loot_eval_count) = count_character_history(char_dir);
    CharacterSummary {
        slug: profile.slug,
        display_name: profile.display_name,
        in_game_name: profile.in_game_name,
        class: profile.class,
        ascendancy: profile.ascendancy,
        league: profile.league,
        current_level: profile.current_level,
        current_milestone: profile.current_milestone,
        guardrail_profile: profile.guardrail_profile,
        active_spec: profile.active_spec,
        tags: profile.tags,
        notes: profile.notes,
        archived: profile.archived,
        active,
        has_planned_spec: char_dir.join("spec.toml").is_file(),
        snapshot_count,
        death_count,
        loot_eval_count,
        created_at: profile.created_at,
        updated_at: profile.updated_at,
    }
}
