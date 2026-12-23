use serde_json::json;
use tracing::{info, warn};

use crate::character::validate::non_empty_trimmed;
use crate::character::{
    list_character_profiles, match_profile_for_game_event, unbound_active_profile,
};
use crate::copilot::{
    DeathDamageKind, DeathDamageType, DeathLogOptions, DeathLogReport, DeathLogResources,
    default_death_log_path, record_auto_death_with_resources,
};

use super::api::{ApiError, AppState, api_error_message, lock_ready_supervisor, resolve_live_spec};
use super::companion::CompanionZone;
use super::companion_hud::build_death_hud_toast;
use super::companion_progress::{active_profile_is_bound, report_unmatched_character};

/// Format a human-readable death source label from the current `Client.txt` zone.
pub fn format_companion_death_source(zone: Option<&CompanionZone>, character_name: &str) -> String {
    if let Some(z) = zone {
        let label = non_empty_trimmed(z.area_name.as_deref()).unwrap_or(z.area_id.as_str());
        if !label.is_empty() {
            return format!("{label} (Lv {})", z.area_level);
        }
    }
    match non_empty_trimmed(Some(character_name)) {
        Some(name) => format!("Slain ({name})"),
        None => "Slain in zone".to_string(),
    }
}

/// Automatically record a `Client.txt` `PlayerSlain` event into `builds/<slug>/deaths.jsonl`
/// with live Pass 4 floor analysis.
pub fn auto_log_companion_death(
    state: &AppState,
    slug: &str,
    character_name: &str,
    timestamp: &str,
    zone: Option<&CompanionZone>,
) -> Result<DeathLogReport, ApiError> {
    let (clean_slug, profile, target_spec_path) = resolve_live_spec(state, slug)?;
    let source = format_companion_death_source(zone, character_name);
    let mut note_parts = vec!["Auto-logged from Client.txt".to_string()];
    if !character_name.trim().is_empty() {
        note_parts.push(format!("Character: {}", character_name.trim()));
    }
    if let Some(z) = zone {
        note_parts.push(format!("Area: {} (Lv {})", z.area_id, z.area_level));
    }
    if !timestamp.trim().is_empty() {
        note_parts.push(format!("Captured: {}", timestamp.trim()));
    }

    let opts = DeathLogOptions {
        build_input: target_spec_path.display().to_string(),
        damage_type: DeathDamageType::Unknown,
        kind: DeathDamageKind::Hit,
        source,
        area_mods: Vec::new(),
        notes: Some(note_parts.join(" · ")),
        profile: Some(profile.guardrail_profile),
        milestone: Some(profile.current_milestone),
        slug: Some(clean_slug.clone()),
        audit_file: None,
        log_file: Some(default_death_log_path(&state.paths, &clean_slug)?),
        no_eval: false,
    };

    let res = state.resources();
    let db = res.db_pool.checkout()?;
    let resources = DeathLogResources {
        graph: Some(&res.graph),
        db: Some(&db),
        keys: Some(&res.keys),
        guardrails: Some(&res.guardrails),
    };
    let mut sup = lock_ready_supervisor(state)?;
    let _guard = state.builds_gate.begin_internal_write();
    record_auto_death_with_resources(&state.paths, Some(&mut sup), &opts, &resources)
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))
}

/// Handle a `Client.txt` `PlayerSlain` event: match character, auto-log to `deaths.jsonl`,
/// and broadcast `player_slain` over SSE.
pub fn handle_companion_player_slain(state: &AppState, timestamp: String, character_name: String) {
    let Ok((active_slug, chars)) = list_character_profiles(&state.paths, false) else {
        return;
    };
    let other_player = state.log_session().is_other_player(&character_name);
    let known_class = state.companion.lookup_ign_class(&character_name);
    let matched = match_profile_for_game_event(
        active_slug.as_deref(),
        &chars,
        &character_name,
        known_class.as_deref().filter(|_| !other_player),
    )
    .or_else(|| {
        (known_class.is_none() && !other_player)
            .then(|| unbound_active_profile(active_slug.as_deref(), &chars))
            .flatten()
    });
    let Some(matched) = matched else {
        if other_player || active_profile_is_bound(active_slug.as_deref(), &chars) {
            info!(target: "poe2lab::companion", character = %character_name, "ignored death of a character without a profile");
        } else {
            report_unmatched_character(
                state,
                format!(
                    "Client.txt death of {character_name} matches no character profile; activate its profile or bind it with `poe2lab char update <slug> --in-game-name {character_name}`"
                ),
            );
        }
        return;
    };
    let zone = state.companion.current_zone();
    let logged_entry = match auto_log_companion_death(
        state,
        &matched.slug,
        &character_name,
        &timestamp,
        zone.as_ref(),
    ) {
        Ok(report) => {
            info!(
                target: "poe2lab::companion",
                slug = %matched.slug,
                ign = %character_name,
                area_id = zone.as_ref().map(|z| z.area_id.as_str()).unwrap_or(""),
                "auto-logged player slain from Client.txt"
            );
            Some(report.entry)
        }
        Err(err) => {
            let msg = api_error_message(&err);
            warn!(slug = %matched.slug, error = %msg, "auto death-log failed");
            state.companion.set_last_error(Some(msg));
            None
        }
    };
    let death_id = logged_entry
        .as_ref()
        .and_then(|e| e.id.clone().or_else(|| Some(e.timestamp_utc.clone())));
    if let Some(ref did) = death_id {
        state
            .companion
            .arm_death_screenshot_watch(matched.slug.clone(), did.clone(), None);
    }
    state.companion.dispatch_hud_toast(build_death_hud_toast(
        &character_name,
        zone.as_ref(),
        logged_entry.as_ref(),
    ));
    state.companion.broadcast_json(
        "player_slain",
        &json!({
            "timestamp": timestamp,
            "character_name": character_name,
            "slug": matched.slug,
            "area_id": zone.as_ref().map(|z| &z.area_id),
            "area_name": zone.as_ref().and_then(|z| z.area_name.as_ref()),
            "area_level": zone.as_ref().map(|z| z.area_level),
            "death_id": death_id,
            "entry": logged_entry,
        }),
    );
}
