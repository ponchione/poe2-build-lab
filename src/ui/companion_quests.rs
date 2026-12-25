use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tracing::{debug, info, warn};

use crate::buildspec::BuildSpec;
use crate::character::store::get_active_character_profile;
use crate::character::{CharacterProfile, save_character, write_live_spec_atomic};
use crate::config::utc_now_iso8601;
use crate::copilot::{
    HudToastKind, HudToastMessage, HudTone, QuestRewardStatus, QuestTrackerView, QuestZoneAlert,
};

use super::api::{ApiError, AppState, resolve_live_spec, run_blocking_json};
use super::companion::CompanionZone;
use super::companion_hud::build_quest_zone_hud_toast;

/// Request payload for `POST /api/characters/{slug}/quests`.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct UpdateCharacterQuestRequest {
    pub quest_id: String,
    pub claimed: Option<bool>,
    pub option: Option<String>,
}

/// Response payload for `POST /api/characters/{slug}/quests`.
#[derive(Debug, Clone, Serialize)]
pub struct UpdateCharacterQuestResponse {
    pub character: CharacterProfile,
    pub quest_tracker: QuestTrackerView,
    pub updated_live_toml: bool,
}

/// `POST /api/characters/{slug}/quests` — Mark/unmark a permanent campaign quest reward or choose an option.
pub async fn post_character_quests(
    State(state): State<Arc<AppState>>,
    AxumPath(slug): AxumPath<String>,
    Json(body): Json<UpdateCharacterQuestRequest>,
) -> Result<Json<UpdateCharacterQuestResponse>, ApiError> {
    run_blocking_json("quest update", move || {
        update_character_quest_sync(&state, &slug, body)
    })
    .await
}

fn persist_quest_reward(
    state: &AppState,
    slug: &str,
    profile: &mut CharacterProfile,
    live_path: &Path,
    quest_id: &str,
    claimed: bool,
    option: Option<&str>,
) -> Result<bool, ApiError> {
    let _live = state.lock_live_writes();
    let _guard = state.builds_gate.begin_internal_write();
    profile.updated_at = utc_now_iso8601();
    save_character(&state.paths, profile)?;
    let mut live_spec = BuildSpec::from_file(live_path).map_err(ApiError::bad_request)?;
    if state.resources().quest_catalog.sync_live_spec_quest_reward(
        &mut live_spec,
        quest_id,
        claimed,
        option,
    ) {
        write_live_spec_atomic(&state.paths, slug, &live_spec)?;
        return Ok(true);
    }
    Ok(false)
}

pub(crate) fn record_logged_quest_rewards(
    state: &AppState,
    slug: &str,
    achievement_ids: &[String],
) {
    let (clean_slug, mut profile, live_path) = match resolve_live_spec(state, slug) {
        Ok(found) => found,
        Err(err) => {
            let msg = err.message();
            warn!(slug = %slug, error = %msg, "failed to resolve live spec for Client.txt quest rewards");
            state.companion.set_last_error(Some(msg));
            return;
        }
    };
    let res = state.resources();
    let mut seen = BTreeSet::new();
    for raw_id in achievement_ids {
        if !seen.insert(raw_id.as_str()) {
            continue;
        }
        let Some(entry) = res.quest_catalog.quest_for_achievement(raw_id) else {
            debug!(target: "poe2lab::companion", slug = %clean_slug, achievement_id = %raw_id, "unmapped Client.txt achievement");
            continue;
        };
        if entry.is_choice() || profile.quest_flags.contains_key(&entry.id) {
            continue;
        }
        profile.quest_flags.insert(entry.id.clone(), true);
        if let Err(err) = persist_quest_reward(
            state,
            &clean_slug,
            &mut profile,
            &live_path,
            &entry.id,
            true,
            None,
        ) {
            let msg = err.message();
            warn!(slug = %clean_slug, quest_id = %entry.id, error = %msg, "failed to record Client.txt quest reward");
            state.companion.set_last_error(Some(msg));
            return;
        }
        info!(target: "poe2lab::companion", slug = %clean_slug, quest_id = %entry.id, achievement_id = %raw_id, "recorded quest reward from Client.txt");
        state.invalidate_character_caches(&clean_slug);
        let stat = entry.stat.clone().unwrap_or_else(|| entry.summary_label());
        state.companion.broadcast_json(
            "live_updated",
            &json!({
                "slug": clean_slug,
                "kind": "quest",
                "quest_id": entry.id,
                "label": entry.info,
                "stat": stat,
            }),
        );
        state.companion.dispatch_hud_toast(HudToastMessage {
            subtitle: Some(entry.info.clone()),
            metrics: vec![stat],
            ..HudToastMessage::new(
                HudToastKind::ZoneQuest,
                HudTone::Good,
                "Quest reward recorded",
            )
        });
    }
}

fn update_character_quest_sync(
    state: &AppState,
    slug: &str,
    body: UpdateCharacterQuestRequest,
) -> Result<UpdateCharacterQuestResponse, ApiError> {
    let (clean_slug, mut profile, live_path) = resolve_live_spec(state, slug)?;
    let res = state.resources();
    let quest_id = body.quest_id.trim();
    let Some(entry) = res.quest_catalog.get(quest_id) else {
        return Err(ApiError::BadRequest(format!(
            "unknown quest_id '{quest_id}'"
        )));
    };

    let (claimed, normalized_opt) = if entry.is_choice() {
        let raw_opt = body.option.as_deref().map(str::trim).unwrap_or("");
        if raw_opt.is_empty() || raw_opt.eq_ignore_ascii_case("none") || body.claimed == Some(false)
        {
            profile.quest_choices.remove(&entry.id);
            profile.quest_flags.insert(entry.id.clone(), false);
            (false, None)
        } else {
            let Some(matched) = entry
                .options
                .iter()
                .find(|opt| opt.eq_ignore_ascii_case(raw_opt))
            else {
                return Err(ApiError::BadRequest(format!(
                    "invalid option '{raw_opt}' for quest '{}'",
                    entry.id
                )));
            };
            profile
                .quest_choices
                .insert(entry.id.clone(), matched.clone());
            profile.quest_flags.insert(entry.id.clone(), true);
            (true, Some(matched.clone()))
        }
    } else {
        let next_claimed = body.claimed.unwrap_or(true);
        profile.quest_flags.insert(entry.id.clone(), next_claimed);
        (next_claimed, None)
    };

    let updated_live_toml = persist_quest_reward(
        state,
        &clean_slug,
        &mut profile,
        &live_path,
        &entry.id,
        claimed,
        normalized_opt.as_deref(),
    )?;

    state.invalidate_overview_cache_slug(&clean_slug);
    let quest_tracker = res
        .quest_catalog
        .build_tracker_view(&profile.quest_flags, &profile.quest_choices);

    Ok(UpdateCharacterQuestResponse {
        character: profile,
        quest_tracker,
        updated_live_toml,
    })
}

fn emit_quest_zone_alert(
    state: &AppState,
    slug: Option<String>,
    zone: &CompanionZone,
    unclaimed: Vec<QuestRewardStatus>,
    dialogue_hint: Option<String>,
) {
    let Some(first) = unclaimed.first() else {
        return;
    };
    let alert = QuestZoneAlert {
        slug,
        area_id: zone.area_id.clone(),
        area_name: zone.label().to_string(),
        act: zone.act.unwrap_or(first.entry.act),
        rewards: unclaimed,
        dialogue_hint,
    };
    state
        .companion
        .dispatch_hud_toast(build_quest_zone_hud_toast(&alert));
    state.companion.broadcast_json("quest_zone", &alert);
}

/// Emit SSE `quest_zone` alert if entering `zone` has unclaimed permanent quest rewards.
pub fn emit_quest_zone_alert_for_area(state: &AppState, zone: &CompanionZone) {
    let active = get_active_character_profile(&state.paths).ok().flatten();
    let (slug, flags, choices) = match active {
        Some((slug, profile)) => (Some(slug), profile.quest_flags, profile.quest_choices),
        None => Default::default(),
    };
    let unclaimed =
        state
            .resources()
            .quest_catalog
            .unclaimed_for_area(&zone.area_id, &flags, &choices);
    emit_quest_zone_alert(state, slug, zone, unclaimed, None);
}

/// Passively surface a spoken boss/NPC dialogue hint when in an unclaimed reward zone.
pub fn handle_npc_dialogue_for_quests(state: &AppState, speaker: &str) {
    let Some(zone) = state.companion.current_zone() else {
        return;
    };
    let Ok(Some((slug, profile))) = get_active_character_profile(&state.paths) else {
        return;
    };
    let res = state.resources();
    let (flags, choices) = (&profile.quest_flags, &profile.quest_choices);
    let Some(hint) = res
        .quest_catalog
        .match_dialogue_hint(&zone.area_id, speaker, flags, choices)
    else {
        return;
    };
    let unclaimed = res
        .quest_catalog
        .unclaimed_for_area(&zone.area_id, flags, choices);
    emit_quest_zone_alert(state, Some(slug), &zone, unclaimed, Some(hint));
}
