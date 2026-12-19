use serde_json::json;
use tracing::{info, warn};

use crate::character::{
    UpdateCharacterOptions, list_character_profiles, match_profile_for_game_event, update_character,
};
use crate::guardrails::MilestonesFile;

use super::api::AppState;

/// Record a `Client.txt` character event that no profile can own and surface it in the companion bar.
pub fn report_unmatched_character(state: &AppState, message: String) {
    warn!(target: "poe2lab::companion", "{message}");
    state.companion.set_last_error(Some(message));
    state
        .companion
        .broadcast_json("companion_state", &state.companion.status_snapshot());
}

/// Handle a `Client.txt` level-up: bind the in-game name the first time the active profile sees
/// its character, track the live level, advance the live milestone, and broadcast `level_up`.
pub fn handle_companion_level_up(
    state: &AppState,
    timestamp: String,
    character_name: String,
    class_name: String,
    level: u8,
) {
    state
        .companion
        .remember_ign_class(&character_name, &class_name);
    let Ok((active_slug, chars)) = list_character_profiles(&state.paths, false) else {
        return;
    };
    let Some(profile) = match_profile_for_game_event(
        active_slug.as_deref(),
        &chars,
        &character_name,
        Some(&class_name),
    ) else {
        report_unmatched_character(
            state,
            format!(
                "Client.txt character {character_name} ({class_name}, level {level}) matches no character profile; create one with `poe2lab char new <slug> --class <class> --activate`"
            ),
        );
        return;
    };
    let slug = profile.slug.clone();
    let previous_level = profile.current_level;
    let bound = profile
        .in_game_name
        .as_deref()
        .is_some_and(|name| !name.trim().is_empty());
    if !bound && level < previous_level {
        report_unmatched_character(
            state,
            format!(
                "Client.txt character {character_name} ({class_name}) is level {level}, below active profile '{slug}' at level {previous_level}; create a profile for it, or bind this one with `poe2lab char update {slug} --in-game-name {character_name} --level {level}`"
            ),
        );
        return;
    }
    if bound && level == previous_level {
        return;
    }
    let next_milestone = advance_milestone_for_level(
        &state.resources().milestones,
        &profile.current_milestone,
        level,
    );
    let milestone_updated = next_milestone.is_some();
    let opts = UpdateCharacterOptions {
        in_game_name: (!bound).then(|| Some(character_name.clone())),
        current_level: Some(level),
        current_milestone: next_milestone,
        ..Default::default()
    };
    let update_res = {
        let _guard = state.builds_gate.begin_internal_write();
        update_character(&state.paths, &slug, opts)
    };
    match update_res {
        Ok(updated) => {
            info!(target: "poe2lab::companion", slug = %updated.slug, level = updated.current_level, milestone = %updated.current_milestone, "auto-updated character level from Client.txt");
            state.invalidate_overview_cache_slug(&slug);
            state.companion.broadcast_json(
                "level_up",
                &json!({
                    "timestamp": timestamp,
                    "character_name": character_name,
                    "class_name": class_name,
                    "level": updated.current_level,
                    "previous_level": previous_level,
                    "slug": updated.slug,
                    "current_milestone": updated.current_milestone,
                    "milestone_updated": milestone_updated,
                }),
            );
        }
        Err(err) => {
            warn!(slug = %slug, error = %err, "failed to update character level from Client.txt");
            state.companion.set_last_error(Some(format!("{err:#}")));
        }
    }
}

/// Determine whether a character's `current_milestone` should advance for `new_level` without ever downgrading.
pub fn advance_milestone_for_level(
    milestones: &MilestonesFile,
    current_milestone: &str,
    new_level: u8,
) -> Option<String> {
    let mut ordered: Vec<(&str, u8)> = milestones
        .milestones
        .iter()
        .map(|(k, v)| (k.as_str(), v.level))
        .collect();
    ordered.sort_by_key(|&(_, lvl)| lvl);
    if ordered.is_empty() {
        return None;
    }

    let (target_name, target_lvl) = ordered
        .iter()
        .copied()
        .find(|&(_, lvl)| new_level <= lvl)
        .unwrap_or_else(|| *ordered.last().expect("non-empty milestones"));

    let current_lvl = milestones
        .milestones
        .get(current_milestone)
        .map(|m| m.level)
        .unwrap_or(0);

    (target_lvl > current_lvl && target_name != current_milestone).then(|| target_name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::WorkspacePaths;

    #[test]
    fn milestone_advancement_progresses_monotonically_without_downgrade() {
        let paths = WorkspacePaths::discover(None).expect("workspace");
        let milestones = MilestonesFile::load_from_workspace(&paths).expect("milestones");
        assert_eq!(advance_milestone_for_level(&milestones, "act1", 12), None);
        assert_eq!(
            advance_milestone_for_level(&milestones, "act1", 17).as_deref(),
            Some("act2")
        );
        assert_eq!(
            advance_milestone_for_level(&milestones, "act2", 35).as_deref(),
            Some("act3")
        );
        assert_eq!(
            advance_milestone_for_level(&milestones, "act3", 45).as_deref(),
            Some("act4")
        );
        assert_eq!(
            advance_milestone_for_level(&milestones, "act4", 56).as_deref(),
            Some("act5")
        );
        assert_eq!(
            advance_milestone_for_level(&milestones, "act5", 61).as_deref(),
            Some("act6")
        );
        assert_eq!(
            advance_milestone_for_level(&milestones, "act6", 68).as_deref(),
            Some("early-maps")
        );
        assert_eq!(
            advance_milestone_for_level(&milestones, "early-maps", 82).as_deref(),
            Some("endgame")
        );
        assert_eq!(
            advance_milestone_for_level(&milestones, "endgame", 25),
            None
        );
    }
}
