use std::collections::BTreeMap;

use serde_json::json;
use tracing::{info, warn};

use crate::character::{
    CharacterProfile, UpdateCharacterOptions, detect_ascendancy_internal_id,
    list_character_profiles, live_spec_path, load_character, load_live_spec,
    match_profile_for_game_event, sync_live_spec_profile_fields, update_character,
};
use crate::copilot::{ClientLogEvent, ClientLogRecentState, ClientLogSession};
use crate::guardrails::canonical_milestone_rank;

use super::api::AppState;
use super::companion_hud::build_level_up_hud_toast;
use super::companion_new_character::offer_new_character;
use super::companion_passives::apply_logged_allocations;
use super::companion_quests::record_logged_quest_rewards;

fn broadcast_level_up(
    state: &AppState,
    timestamp: &str,
    character_name: &str,
    class_name: &str,
    previous_level: u8,
    updated: &CharacterProfile,
    milestone_updated: bool,
) {
    state.companion.broadcast_json(
        "level_up",
        &json!({
            "timestamp": timestamp,
            "character_name": character_name,
            "class_name": class_name,
            "ascendancy": updated.ascendancy,
            "level": updated.current_level,
            "previous_level": previous_level,
            "slug": updated.slug,
            "current_milestone": updated.current_milestone,
            "milestone_updated": milestone_updated,
        }),
    );
}

/// Record a `Client.txt` character event that no profile can own and surface it in the companion bar.
pub fn report_unmatched_character(state: &AppState, message: String) {
    warn!(target: "poe2lab::companion", "{message}");
    state.companion.set_last_error(Some(message));
    state
        .companion
        .broadcast_json("companion_state", &state.companion.status_snapshot());
}

/// Whether the active profile already has its in-game name bound, so an event for another name
/// is a party member, stranger, or alt rather than a profile the user still needs to set up.
pub(crate) fn active_profile_is_bound(
    active_slug: Option<&str>,
    profiles: &[CharacterProfile],
) -> bool {
    profiles.iter().any(|p| {
        !p.archived
            && active_slug == Some(p.slug.as_str())
            && p.in_game_name
                .as_deref()
                .is_some_and(|n| !n.trim().is_empty())
    })
}

/// Handle a `Client.txt` level-up. A profile already bound to the name follows the logged level
/// and ascendancy. The active unbound profile binds the name only when the level is its own level
/// or the next one, so another character never takes it over. A character no profile takes is
/// offered for one-click tracking. Returns `true` when the line belongs to one of the user's
/// profiles.
pub fn handle_companion_level_up(
    state: &AppState,
    timestamp: String,
    character_name: String,
    class_name: String,
    level: u8,
) -> bool {
    state
        .companion
        .remember_ign_class(&character_name, &class_name);
    if state.log_session().is_other_player(&character_name) {
        info!(target: "poe2lab::companion", character = %character_name, level, "ignored level-up of another player");
        return false;
    }
    let Ok((active_slug, chars)) = list_character_profiles(&state.paths, false) else {
        return false;
    };
    let Some(profile) = match_profile_for_game_event(
        active_slug.as_deref(),
        &chars,
        &character_name,
        Some(&class_name),
    ) else {
        offer_new_character(state, &timestamp, &character_name, &class_name, level);
        return false;
    };
    let slug = profile.slug.clone();
    let previous_level = profile.current_level;
    let bound = profile
        .in_game_name
        .as_deref()
        .is_some_and(|name| !name.trim().is_empty());
    if !bound && !(previous_level..=previous_level.saturating_add(1)).contains(&level) {
        report_unmatched_character(
            state,
            format!(
                "Client.txt character {character_name} ({class_name}) is level {level}, but active profile '{slug}' is level {previous_level}, so it was not bound automatically; if it is this character, set its in-game name and level in the Build menu or run `poe2lab char update {slug} --in-game-name {character_name} --level {level}`"
            ),
        );
        offer_new_character(state, &timestamp, &character_name, &class_name, level);
        return false;
    }
    let live_asc = detect_ascendancy_internal_id(&profile.class, &class_name);
    let changed = apply_logged_level(
        state,
        profile,
        (!bound).then_some(character_name.as_str()),
        level,
        live_asc.as_deref(),
    );
    let held = state.log_session().claim(&character_name);
    let had_held = !held.is_empty();
    apply_owned_log_events(state, &character_name, held);
    let Some(mut updated) = changed else {
        return true;
    };
    if had_held && let Ok(fresh) = load_character(&state.paths, &updated.slug) {
        updated.current_milestone = fresh.current_milestone;
    }
    let milestone_updated = updated.current_milestone != profile.current_milestone;
    if updated.current_level != previous_level {
        state.companion.dispatch_hud_toast(build_level_up_hud_toast(
            state,
            &updated.slug,
            &character_name,
            previous_level,
            updated.current_level,
            &updated.current_milestone,
            milestone_updated,
        ));
        broadcast_level_up(
            state,
            &timestamp,
            &character_name,
            &class_name,
            previous_level,
            &updated,
            milestone_updated,
        );
        if state.companion.auto_install_build() {
            super::companion_export::trigger_companion_live_build_hot_reload(
                state,
                &updated.slug,
                updated.current_level,
                &updated.current_milestone,
            );
        }
    }
    true
}

/// The ascendancy whose passives the live tree holds, if any.
fn live_tree_ascendancy(state: &AppState, slug: &str) -> Option<String> {
    let live = load_live_spec(&state.paths, slug).ok()??;
    let res = state.resources();
    let taken = live
        .tree
        .nodes
        .iter()
        .find_map(|&id| res.graph.node(id)?.ascendancy_id.clone())?;
    let current = live.character.ascendancy;
    Some(if current.is_empty() { taken } else { current })
}

/// Sets the profile's level (and in-game name when binding) and the live sheet's level and
/// ascendancy. The logged class decides ascendancy, except that a base class name means not yet
/// ascended only while the live tree holds no ascendancy passives: the game names the ascendancy
/// from the next level-up on, so the last logged class can predate the trial.
fn apply_logged_level(
    state: &AppState,
    profile: &CharacterProfile,
    bind_name: Option<&str>,
    level: u8,
    live_asc: Option<&str>,
) -> Option<CharacterProfile> {
    let _live = state.lock_live_writes();
    let live_asc = live_asc
        .map(str::to_string)
        .or_else(|| live_tree_ascendancy(state, &profile.slug));
    let live_asc = live_asc.as_deref();
    let profile_asc_changed = live_asc.is_some_and(|asc| {
        !profile
            .ascendancy
            .as_deref()
            .is_some_and(|cur| cur.eq_ignore_ascii_case(asc))
    });
    let _guard = state.builds_gate.begin_internal_write();
    let profile_changed =
        bind_name.is_some() || profile_asc_changed || level != profile.current_level;
    let updated = if profile_changed {
        let opts = UpdateCharacterOptions {
            in_game_name: bind_name.map(|n| Some(n.to_string())),
            ascendancy: profile_asc_changed.then(|| live_asc.map(str::to_string)),
            current_level: Some(level),
            ..Default::default()
        };
        match update_character(&state.paths, &profile.slug, opts) {
            Ok(updated) => updated,
            Err(err) => {
                warn!(slug = %profile.slug, error = %err, "failed to update character from Client.txt");
                state.companion.set_last_error(Some(format!("{err:#}")));
                return None;
            }
        }
    } else {
        profile.clone()
    };
    let live_changed = live_spec_path(&state.paths, &updated)
        .and_then(|_| {
            sync_live_spec_profile_fields(
                &state.paths,
                &updated.slug,
                Some(level),
                Some(live_asc),
                None,
            )
        })
        .unwrap_or_else(|err| {
            warn!(slug = %updated.slug, error = %err, "failed to sync live.toml from Client.txt");
            false
        });
    if !profile_changed && !live_changed {
        return None;
    }
    info!(target: "poe2lab::companion", slug = %updated.slug, level = updated.current_level, "updated live level from Client.txt");
    state.invalidate_character_caches(&updated.slug);
    Some(updated)
}

/// Apply zone entries and passive allocations that the `Client.txt` session attributed to the
/// user's character `owner`: the live act moves up to the zone's campaign act, and allocations
/// newer than the profile's passive cursor land on the live tree.
pub fn apply_owned_log_events(state: &AppState, owner: &str, events: Vec<ClientLogEvent>) {
    let Ok((active_slug, chars)) = list_character_profiles(&state.paths, false) else {
        return;
    };
    let Some(profile) = match_profile_for_game_event(active_slug.as_deref(), &chars, owner, None)
    else {
        return;
    };
    let res = state.resources();
    let mut next_milestone: Option<String> = None;
    let mut allocations: Vec<(String, String)> = Vec::new();
    let mut achievements: Vec<String> = Vec::new();
    for event in events {
        match event {
            ClientLogEvent::ZoneEntered {
                area_id,
                area_level,
                ..
            } => {
                let current = next_milestone
                    .as_deref()
                    .unwrap_or(&profile.current_milestone);
                if let Some(ms) = res
                    .world_areas
                    .resolve(&area_id, area_level)
                    .inferred_milestone
                    .filter(|ms| {
                        canonical_milestone_rank(ms) > canonical_milestone_rank(current)
                            && res.milestones.get(ms).is_ok()
                    })
                {
                    next_milestone = Some(ms);
                }
            }
            ClientLogEvent::PassiveAllocated {
                timestamp,
                string_id,
                ..
            } if profile
                .passive_log_cursor
                .as_deref()
                .is_none_or(|cursor| timestamp.as_str() >= cursor) =>
            {
                allocations.push((timestamp, string_id));
            }
            ClientLogEvent::AchievementStored { achievement_id, .. } => {
                achievements.push(achievement_id);
            }
            _ => {}
        }
    }
    if let Some(ms) = next_milestone {
        advance_live_milestone(state, &profile.slug, &ms);
    }
    if !allocations.is_empty() {
        apply_logged_allocations(state, &profile.slug, &allocations);
    }
    if !achievements.is_empty() {
        record_logged_quest_rewards(state, &profile.slug, &achievements);
    }
}

fn advance_live_milestone(state: &AppState, slug: &str, milestone: &str) {
    let res = {
        let _live = state.lock_live_writes();
        let _guard = state.builds_gate.begin_internal_write();
        let opts = UpdateCharacterOptions {
            current_milestone: Some(milestone.to_string()),
            ..Default::default()
        };
        update_character(&state.paths, slug, opts).and_then(|updated| {
            sync_live_spec_profile_fields(&state.paths, slug, None, None, Some(milestone))
                .map(|_| updated)
        })
    };
    match res {
        Ok(updated) => {
            info!(target: "poe2lab::companion", slug = %slug, milestone = %updated.current_milestone, "advanced live act from Client.txt zone");
            state.invalidate_character_caches(slug);
            state.companion.broadcast_json(
                "live_updated",
                &json!({ "slug": slug, "kind": "milestone", "milestone": updated.current_milestone }),
            );
        }
        Err(err) => {
            warn!(slug = %slug, error = %err, "failed to advance live act from Client.txt");
            state.companion.set_last_error(Some(format!("{err:#}")));
        }
    }
}

/// Catch up from the tail of `Client.txt` when the companion starts mid-session: profiles already
/// bound to a logged name take its latest level and ascendancy, then zone acts and passive
/// allocations attributed to them. Nothing is bound from old lines, and the session attribution
/// reached at the end of the tail carries on into live tailing.
pub fn catch_up_character_from_recent_state(state: &AppState, recent: &ClientLogRecentState) {
    let Ok((active_slug, chars)) = list_character_profiles(&state.paths, false) else {
        return;
    };
    let mut session = ClientLogSession::default();
    let mut levels: BTreeMap<String, (String, u8)> = BTreeMap::new();
    let mut owned: BTreeMap<String, Vec<ClientLogEvent>> = BTreeMap::new();
    for event in &recent.events {
        if let ClientLogEvent::LevelUp {
            character_name,
            class_name,
            level,
            ..
        } = event
        {
            let own = !session.is_other_player(character_name)
                && match_profile_for_game_event(
                    active_slug.as_deref(),
                    &chars,
                    character_name,
                    None,
                )
                .is_some();
            if own {
                levels.insert(character_name.clone(), (class_name.clone(), *level));
                let held = session.claim(character_name);
                owned
                    .entry(character_name.clone())
                    .or_default()
                    .extend(held);
            }
        } else if let Some(owner) = session.observe(event) {
            owned.entry(owner).or_default().push(event.clone());
        }
    }
    for (name, (class_name, level)) in &levels {
        state.companion.remember_ign_class(name, class_name);
        let Some(profile) =
            match_profile_for_game_event(active_slug.as_deref(), &chars, name, None)
        else {
            continue;
        };
        let live_asc = detect_ascendancy_internal_id(&profile.class, class_name);
        let level = (*level).max(profile.current_level);
        if let Some(updated) = apply_logged_level(state, profile, None, level, live_asc.as_deref())
            && updated.current_level != profile.current_level
        {
            broadcast_level_up(
                state,
                recent.last_event_timestamp.as_deref().unwrap_or(""),
                name,
                class_name,
                profile.current_level,
                &updated,
                false,
            );
        }
    }
    for (owner, events) in owned {
        apply_owned_log_events(state, &owner, events);
    }
    *state.log_session() = session;
}
