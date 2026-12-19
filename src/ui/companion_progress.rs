use serde_json::json;
use tracing::{info, warn};

use crate::character::{
    UpdateCharacterOptions, detect_ascendancy_internal_id, list_character_profiles,
    match_profile_for_game_event, sync_live_spec_profile_fields, update_character,
};
use crate::copilot::ClientLogRecentState;
use crate::guardrails::{MilestonesFile, canonical_milestone_rank};

use super::api::AppState;
use super::companion_hud::build_level_up_hud_toast;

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
    let detected_asc = detect_ascendancy_internal_id(&profile.class, &class_name);
    let asc_changed = detected_asc.as_ref().is_some_and(|asc| {
        !profile
            .ascendancy
            .as_deref()
            .is_some_and(|cur| cur.eq_ignore_ascii_case(asc))
    });
    if bound && level == previous_level && !asc_changed {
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
        ascendancy: asc_changed.then(|| detected_asc.clone()),
        current_level: Some(level),
        current_milestone: next_milestone,
        ..Default::default()
    };
    let update_res = {
        let _guard = state.builds_gate.begin_internal_write();
        let res = update_character(&state.paths, &slug, opts);
        if res.is_ok() {
            let live_asc = detected_asc.as_deref().map(Some);
            let live_ms = res.as_ref().ok().map(|u| u.current_milestone.as_str());
            let live_lvl = res.as_ref().ok().map(|u| u.current_level);
            if let Err(err) =
                sync_live_spec_profile_fields(&state.paths, &slug, live_lvl, live_asc, live_ms)
            {
                warn!(slug = %slug, error = %err, "failed to sync live.toml after Client.txt level-up");
            }
        }
        res
    };
    match update_res {
        Ok(updated) => {
            info!(target: "poe2lab::companion", slug = %updated.slug, level = updated.current_level, milestone = %updated.current_milestone, "auto-updated character level from Client.txt");
            state.invalidate_character_caches(&slug);
            state.companion.dispatch_hud_toast(build_level_up_hud_toast(
                state,
                &updated.slug,
                &character_name,
                previous_level,
                updated.current_level,
                &updated.current_milestone,
                milestone_updated,
            ));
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
            if state.companion.auto_install_build() {
                super::companion_export::trigger_companion_live_build_hot_reload(
                    state,
                    &updated.slug,
                    updated.current_level,
                    &updated.current_milestone,
                );
            }
        }
        Err(err) => {
            warn!(slug = %slug, error = %err, "failed to update character level from Client.txt");
            state.companion.set_last_error(Some(format!("{err:#}")));
        }
    }
}

/// Apply monotonic startup catch-up from the recent tail of `Client.txt` when launching mid-session.
pub fn catch_up_character_from_recent_state(state: &AppState, recent: &ClientLogRecentState) {
    let Ok((active_slug, chars)) = list_character_profiles(&state.paths, false) else {
        return;
    };
    let milestones = &state.resources().milestones;
    let inferred_ms = recent
        .inferred_milestone
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty() && milestones.get(m).is_ok());

    let matched = recent.character_name.as_deref().and_then(|name| {
        match_profile_for_game_event(
            active_slug.as_deref(),
            &chars,
            name,
            recent.class_name.as_deref(),
        )
    });

    if let Some(profile) = matched {
        let slug = profile.slug.clone();
        let previous_level = profile.current_level;
        let bound = profile
            .in_game_name
            .as_deref()
            .is_some_and(|n| !n.trim().is_empty());
        let new_level = recent.level.filter(|&lvl| lvl > previous_level);
        let effective_level = new_level.unwrap_or(previous_level);
        let detected_asc = recent
            .class_name
            .as_deref()
            .and_then(|cls| detect_ascendancy_internal_id(&profile.class, cls));
        let asc_changed = detected_asc.as_ref().is_some_and(|asc| {
            !profile
                .ascendancy
                .as_deref()
                .is_some_and(|cur| cur.eq_ignore_ascii_case(asc))
        });

        let lvl_ms =
            advance_milestone_for_level(milestones, &profile.current_milestone, effective_level);
        let target_ms =
            pick_higher_milestone(&profile.current_milestone, lvl_ms.as_deref(), inferred_ms);
        let bind_ign = (!bound && recent.level.is_none_or(|lvl| lvl >= previous_level))
            .then(|| recent.character_name.clone())
            .flatten();

        if new_level.is_none() && !asc_changed && target_ms.is_none() && bind_ign.is_none() {
            return;
        }
        let milestone_updated = target_ms.is_some();
        let opts = UpdateCharacterOptions {
            in_game_name: bind_ign.map(Some),
            ascendancy: asc_changed.then(|| detected_asc.clone()),
            current_level: new_level,
            current_milestone: target_ms,
            ..Default::default()
        };
        let update_res = {
            let _guard = state.builds_gate.begin_internal_write();
            let res = update_character(&state.paths, &slug, opts);
            if let Ok(ref updated) = res {
                let live_asc = detected_asc.as_deref().map(Some);
                let _ = sync_live_spec_profile_fields(
                    &state.paths,
                    &slug,
                    new_level,
                    live_asc,
                    milestone_updated.then_some(updated.current_milestone.as_str()),
                );
            }
            res
        };
        if let Ok(updated) = update_res {
            info!(target: "poe2lab::companion", slug = %updated.slug, level = updated.current_level, milestone = %updated.current_milestone, "caught up character state from Client.txt tail");
            state.invalidate_character_caches(&slug);
            if new_level.is_some() || milestone_updated {
                state.companion.broadcast_json(
                    "level_up",
                    &json!({
                        "timestamp": recent.last_event_timestamp.clone().unwrap_or_default(),
                        "character_name": recent.character_name.clone().unwrap_or_default(),
                        "class_name": recent.class_name.clone().unwrap_or_else(|| updated.class.clone()),
                        "ascendancy": updated.ascendancy,
                        "level": updated.current_level,
                        "previous_level": previous_level,
                        "slug": updated.slug,
                        "current_milestone": updated.current_milestone,
                        "milestone_updated": milestone_updated,
                    }),
                );
            }
        }
        return;
    }

    if recent.character_name.is_none()
        && let Some(inf) = inferred_ms
        && let Some(active) = active_slug.as_deref()
        && let Some(profile) = chars.iter().find(|c| !c.archived && c.slug == active)
        && let Some(next_ms) = pick_higher_milestone(&profile.current_milestone, None, Some(inf))
    {
        let slug = profile.slug.clone();
        let opts = UpdateCharacterOptions {
            current_milestone: Some(next_ms),
            ..Default::default()
        };
        let update_res = {
            let _guard = state.builds_gate.begin_internal_write();
            let res = update_character(&state.paths, &slug, opts);
            if let Ok(ref updated) = res {
                let _ = sync_live_spec_profile_fields(
                    &state.paths,
                    &slug,
                    None,
                    None,
                    Some(&updated.current_milestone),
                );
            }
            res
        };
        if let Ok(updated) = update_res {
            info!(target: "poe2lab::companion", slug = %updated.slug, milestone = %updated.current_milestone, "caught up milestone from Client.txt recent zone");
            state.invalidate_character_caches(&slug);
        }
    }
}

fn pick_higher_milestone(
    current: &str,
    cand_a: Option<&str>,
    cand_b: Option<&str>,
) -> Option<String> {
    let cur_rank = canonical_milestone_rank(current);
    let mut best: Option<(&str, usize)> = None;
    for cand in [cand_a, cand_b].into_iter().flatten() {
        let rank = canonical_milestone_rank(cand);
        if rank > cur_rank && best.is_none_or(|(_, r)| rank > r) {
            best = Some((cand, rank));
        }
    }
    best.map(|(m, _)| m.to_string())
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
