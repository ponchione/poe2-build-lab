use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::Deserialize;
use tracing::info;

use crate::buildspec::lookup_class;
use crate::character::validate::lookup_ascendancy_any;
use crate::character::{
    CharacterProfile, CreateCharacterOptions, UpdateCharacterOptions, character_dir,
    create_character, load_character, update_character,
};
use crate::config::WorkspacePaths;
use crate::copilot::{DEFAULT_HUD_DURATION_MS, HudToastKind, HudToastMessage, HudTone};

use super::api::{ApiError, AppState, run_blocking};
use super::companion_progress::handle_companion_level_up;
use super::companion_types::PendingNewCharacter;

/// Request payload for `POST /api/companion/new-character`.
#[derive(Debug, Deserialize)]
pub struct TrackNewCharacterRequest {
    pub character_name: String,
}

/// Offer a `Client.txt` character that no profile owns for one-click tracking, unless the user
/// already dismissed that name this session.
pub(super) fn offer_new_character(
    state: &AppState,
    timestamp: &str,
    character_name: &str,
    class_name: &str,
    level: u8,
) {
    let offer = PendingNewCharacter {
        character_name: character_name.trim().to_string(),
        class_name: class_name.trim().to_string(),
        level,
        timestamp: timestamp.to_string(),
    };
    let (offered, first_offer) = {
        let mut guard = state
            .companion
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let first_offer = guard
            .pending_new_character
            .as_ref()
            .is_none_or(|o| !o.character_name.eq_ignore_ascii_case(&offer.character_name));
        (guard.offer_new_character(offer), first_offer)
    };
    if offered {
        info!(target: "poe2lab::companion", character = %character_name, class = %class_name, level, "offered untracked character");
        if first_offer {
            state.companion.dispatch_hud_toast(HudToastMessage {
                kind: HudToastKind::Info,
                tone: HudTone::Info,
                title: format!("New character: {character_name}"),
                subtitle: Some(format!("Lv {level} {class_name} has no profile")),
                metrics: vec!["Track it from the workbench banner".to_string()],
                warnings: Vec::new(),
                duration_ms: DEFAULT_HUD_DURATION_MS,
                chime: None,
            });
        }
        state
            .companion
            .broadcast_json("companion_state", &state.companion.status_snapshot());
    }
}

/// `POST /api/companion/new-character`: create, activate, and bind a profile for the pending
/// `Client.txt` character, then replay its level-up so held zone and passive lines land on it.
pub async fn post_track_new_character(
    State(state): State<Arc<AppState>>,
    Json(body): Json<TrackNewCharacterRequest>,
) -> Result<(StatusCode, Json<CharacterProfile>), ApiError> {
    let profile = run_blocking("track new character", move || {
        track_pending_new_character(&state, &body.character_name)
    })
    .await?;
    Ok((StatusCode::CREATED, Json(profile)))
}

fn track_pending_new_character(
    state: &AppState,
    character_name: &str,
) -> Result<CharacterProfile, ApiError> {
    let (offer, zone_milestone) = {
        let guard = state
            .companion
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let offer = guard
            .pending_new_character
            .clone()
            .filter(|o| o.character_name.eq_ignore_ascii_case(character_name.trim()))
            .ok_or_else(|| {
                ApiError::Conflict(format!(
                    "no untracked character named '{character_name}' is waiting"
                ))
            })?;
        let zone_milestone = guard
            .current_zone
            .as_ref()
            .and_then(|z| z.inferred_milestone.clone());
        (offer, zone_milestone)
    };
    let (class, ascendancy) = match lookup_class(&offer.class_name) {
        Some(cls) => (cls.name.to_string(), None),
        None => {
            let asc = lookup_ascendancy_any(&offer.class_name).ok_or_else(|| {
                ApiError::BadRequest(format!("unknown PoE 2 class '{}'", offer.class_name))
            })?;
            (
                asc.class_name.to_string(),
                Some(asc.internal_id.to_string()),
            )
        }
    };
    let milestone = zone_milestone.filter(|ms| state.resources().milestones.get(ms).is_ok());
    let slug = {
        let _live = state.lock_live_writes();
        let _guard = state.builds_gate.begin_internal_write();
        let created = create_character(
            &state.paths,
            CreateCharacterOptions {
                slug: free_slug(&state.paths, &offer.character_name)?,
                display_name: Some(offer.character_name.clone()),
                class: Some(class),
                ascendancy,
                current_level: Some(offer.level),
                current_milestone: milestone,
                activate: true,
                ..Default::default()
            },
        )
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
        update_character(
            &state.paths,
            &created.slug,
            UpdateCharacterOptions {
                in_game_name: Some(Some(offer.character_name.clone())),
                ..Default::default()
            },
        )?;
        created.slug
    };
    info!(target: "poe2lab::companion", slug = %slug, character = %offer.character_name, "tracking new character from Client.txt");
    state.invalidate_character_caches(&slug);
    {
        let mut guard = state
            .companion
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.pending_new_character.as_ref() == Some(&offer) {
            guard.pending_new_character = None;
        }
    }
    handle_companion_level_up(
        state,
        offer.timestamp,
        offer.character_name,
        offer.class_name,
        offer.level,
    );
    state
        .companion
        .broadcast_json("companion_state", &state.companion.status_snapshot());
    Ok(load_character(&state.paths, &slug)?)
}

fn free_slug(paths: &WorkspacePaths, character_name: &str) -> Result<String, ApiError> {
    let cleaned: String = character_name
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '-'
            }
        })
        .take(64)
        .collect();
    let base = match cleaned.trim_matches('-') {
        "" => "character".to_string(),
        trimmed => trimmed.to_string(),
    };
    for n in 1..1000 {
        let slug = if n == 1 {
            base.clone()
        } else {
            format!("{base}-{n}")
        };
        if !character_dir(paths, &slug)?.exists() {
            return Ok(slug);
        }
    }
    Err(ApiError::Conflict(format!(
        "no free profile slug for '{character_name}'"
    )))
}
