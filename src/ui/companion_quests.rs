use std::collections::BTreeMap;
use std::fs;
use std::sync::{Arc, OnceLock};

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use serde::{Deserialize, Serialize};

use crate::buildspec::BuildSpec;
use crate::character::{
    CharacterProfile, current_utc_iso8601, get_active_character, live_spec_file_path,
    load_character, save_character,
};
use crate::copilot::{QuestTrackerView, QuestZoneAlert};

use super::api::{ApiError, AppState, resolve_char_profile_and_spec_path};
use super::companion_hud::build_quest_zone_hud_toast;

/// Request payload for `POST /api/characters/{slug}/quests`.
#[derive(Debug, Default, Deserialize)]
pub struct UpdateCharacterQuestRequest {
    pub quest_id: String,
    #[serde(default)]
    pub claimed: Option<bool>,
    #[serde(default)]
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
    let state_cloned = Arc::clone(&state);
    let resp = tokio::task::spawn_blocking(move || {
        update_character_quest_sync(&state_cloned, &slug, body)
    })
    .await
    .map_err(|e| ApiError::Internal(anyhow::anyhow!("quest update task failed: {e}")))??;
    Ok(Json(resp))
}

fn update_character_quest_sync(
    state: &AppState,
    slug: &str,
    body: UpdateCharacterQuestRequest,
) -> Result<UpdateCharacterQuestResponse, ApiError> {
    let (clean_slug, mut profile, _, _) =
        resolve_char_profile_and_spec_path(&state.paths, slug, "planned")?;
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

    let mut updated_live_toml = false;
    {
        let _guard = state.builds_gate.begin_internal_write();
        profile.updated_at = current_utc_iso8601();
        save_character(&state.paths, &profile)?;

        let live_path = live_spec_file_path(&state.paths, &clean_slug)?;
        if live_path.is_file()
            && let Ok(mut live_spec) = BuildSpec::from_file(&live_path)
            && res.quest_catalog.sync_live_spec_quest_reward(
                &mut live_spec,
                &entry.id,
                claimed,
                normalized_opt.as_deref(),
            )
        {
            let toml_text = live_spec
                .to_toml_string()
                .map_err(|e| ApiError::Internal(anyhow::anyhow!("{e:#}")))?;
            fs::write(&live_path, toml_text).map_err(|e| {
                ApiError::Internal(anyhow::anyhow!("failed writing live.toml: {e}"))
            })?;
            updated_live_toml = true;
        }
    }

    state.invalidate_overview_cache_slug(&clean_slug);
    let quest_tracker = res
        .quest_catalog
        .build_tracker_view(&profile.quest_flags, &profile.quest_choices);
    refresh_active_quest_zone_after_update(state, &clean_slug, &profile);

    Ok(UpdateCharacterQuestResponse {
        character: profile,
        quest_tracker,
        updated_live_toml,
    })
}

fn refresh_active_quest_zone_after_update(
    state: &AppState,
    slug: &str,
    profile: &CharacterProfile,
) {
    let Some(zone) = state.companion.current_zone() else {
        return;
    };
    let res = state.resources();
    let unclaimed = res.quest_catalog.unclaimed_for_area(
        &zone.area_id,
        &profile.quest_flags,
        &profile.quest_choices,
    );
    if unclaimed.is_empty() {
        state.companion.set_active_quest_zone(None);
    } else {
        let area_name = zone
            .area_name
            .clone()
            .unwrap_or_else(|| zone.area_id.clone());
        state.companion.set_active_quest_zone(Some(QuestZoneAlert {
            slug: Some(slug.to_string()),
            area_id: zone.area_id,
            area_name,
            act: zone.act.unwrap_or(0),
            rewards: unclaimed,
            dialogue_hint: None,
        }));
    }
    state
        .companion
        .broadcast_json("companion_state", &state.companion.status_snapshot());
}

/// Emit SSE `quest_zone` alert if entering `area_id` has unclaimed permanent quest rewards.
pub fn emit_quest_zone_alert_for_area(
    state: &AppState,
    area_id: &str,
    area_name: &str,
    act: Option<u8>,
) {
    let res = state.resources();
    let active_slug = get_active_character(&state.paths).ok().flatten();
    let profile = active_slug
        .as_deref()
        .and_then(|s| load_character(&state.paths, s).ok());
    static EMPTY_B: OnceLock<BTreeMap<String, bool>> = OnceLock::new();
    static EMPTY_S: OnceLock<BTreeMap<String, String>> = OnceLock::new();
    let (flags, choices) = profile
        .as_ref()
        .map(|p| (&p.quest_flags, &p.quest_choices))
        .unwrap_or_else(|| {
            (
                EMPTY_B.get_or_init(BTreeMap::new),
                EMPTY_S.get_or_init(BTreeMap::new),
            )
        });
    let unclaimed = res
        .quest_catalog
        .unclaimed_for_area(area_id, flags, choices);
    if unclaimed.is_empty() {
        state.companion.set_active_quest_zone(None);
        return;
    }
    let alert = QuestZoneAlert {
        slug: active_slug,
        area_id: area_id.to_string(),
        area_name: area_name.to_string(),
        act: act.unwrap_or_else(|| unclaimed[0].entry.act),
        rewards: unclaimed,
        dialogue_hint: None,
    };
    state.companion.set_active_quest_zone(Some(alert.clone()));
    state
        .companion
        .dispatch_hud_toast(build_quest_zone_hud_toast(&alert));
    state.companion.broadcast_json("quest_zone", &alert);
}

/// Passively surface a spoken boss/NPC dialogue hint when in an unclaimed reward zone.
pub fn handle_npc_dialogue_for_quests(state: &AppState, speaker: &str) {
    let Some(zone) = state.companion.current_zone() else {
        return;
    };
    let active_slug = get_active_character(&state.paths).ok().flatten();
    let Some(profile) = active_slug
        .as_deref()
        .and_then(|s| load_character(&state.paths, s).ok())
    else {
        return;
    };
    let res = state.resources();
    let Some(hint) = res.quest_catalog.match_dialogue_hint(
        &zone.area_id,
        speaker,
        &profile.quest_flags,
        &profile.quest_choices,
    ) else {
        return;
    };
    let unclaimed = res.quest_catalog.unclaimed_for_area(
        &zone.area_id,
        &profile.quest_flags,
        &profile.quest_choices,
    );
    if unclaimed.is_empty() {
        return;
    }
    let alert = QuestZoneAlert {
        slug: active_slug,
        area_id: zone.area_id.clone(),
        area_name: zone.area_name.unwrap_or(zone.area_id),
        act: zone.act.unwrap_or_else(|| unclaimed[0].entry.act),
        rewards: unclaimed,
        dialogue_hint: Some(hint),
    };
    state.companion.set_active_quest_zone(Some(alert.clone()));
    state
        .companion
        .dispatch_hud_toast(build_quest_zone_hud_toast(&alert));
    state.companion.broadcast_json("quest_zone", &alert);
}
