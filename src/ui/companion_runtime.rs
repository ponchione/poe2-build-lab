use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::json;
use tracing::{debug, info, warn};

use crate::character::{
    UpdateCharacterOptions, current_utc_iso8601, get_active_character, list_character_profiles,
    match_profile_for_game_event, update_character,
};
use crate::copilot::{
    ClientLogEvent, ClientLogTailer, ClipboardPayload, CompanionClipboardConfig,
    CompanionClipboardEvent, RECENT_STATE_TAIL_BYTES, discover_client_txt, read_recent_state,
    run_companion_clipboard_loop,
};
use crate::guardrails::MilestonesFile;

use super::api::{AppState, api_error_message, evaluate_and_record_item_sync};
use super::companion::{CompanionZone, PendingShareCode};
use super::companion_death::handle_companion_player_slain;
use super::upstream::spawn_startup_upstream_check;

const CLIENT_LOG_REDISCOVER_INTERVAL: Duration = Duration::from_secs(5);
const SLEEP_SLICE: Duration = Duration::from_millis(100);

/// Runtime options for background companion workers launched via `poe2lab ui --companion`.
#[derive(Debug, Clone)]
pub struct CompanionRuntimeConfig {
    pub client_txt: Option<PathBuf>,
    pub auto_install_build: bool,
    pub clipboard_interval_ms: u64,
    pub client_log_poll_ms: u64,
}

impl Default for CompanionRuntimeConfig {
    fn default() -> Self {
        Self {
            client_txt: None,
            auto_install_build: false,
            clipboard_interval_ms: 400,
            client_log_poll_ms: 400,
        }
    }
}

/// Start foreground-gated clipboard watching, `Client.txt` tailing, and startup upstream checks.
pub fn start_companion_runtime(state: Arc<AppState>, config: CompanionRuntimeConfig) {
    state
        .companion
        .mark_companion_mode(config.auto_install_build);

    let clip_state = Arc::clone(&state);
    let clip_paused = state.companion.watch_paused_flag();
    let clip_stop = state.companion.stop_flag();
    let clip_cfg = CompanionClipboardConfig {
        interval_ms: config.clipboard_interval_ms.max(50),
        foreground_gate: true,
    };
    if let Ok(handle) = thread::Builder::new()
        .name("poe2-clipboard".to_string())
        .spawn(move || {
            run_companion_clipboard_loop(&clip_cfg, clip_paused, clip_stop, |ev| {
                handle_clipboard_event(&clip_state, ev);
            });
        })
    {
        state.companion.register_thread(handle);
    }

    let log_state = Arc::clone(&state);
    let explicit_client_txt = config.client_txt;
    let poll_ms = config.client_log_poll_ms.max(50);
    if let Ok(handle) = thread::Builder::new()
        .name("poe2-client-log".to_string())
        .spawn(move || {
            run_client_log_loop(
                log_state,
                explicit_client_txt,
                Duration::from_millis(poll_ms),
            );
        })
    {
        state.companion.register_thread(handle);
    }

    spawn_startup_upstream_check(state);
}

fn sleep_interruptible(stop: &AtomicBool, total: Duration) {
    let deadline = Instant::now() + total;
    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let step = (deadline - now).min(SLEEP_SLICE);
        thread::sleep(step);
    }
}

fn run_client_log_loop(
    state: Arc<AppState>,
    explicit_path: Option<PathBuf>,
    poll_interval: Duration,
) {
    let stop = state.companion.stop_flag();
    let mut tailer: Option<ClientLogTailer> = None;
    let mut last_discovery: Option<Instant> = None;

    while !stop.load(Ordering::Relaxed) {
        if !state.companion.client_log_enabled() {
            if tailer.take().is_some() {
                state.companion.set_client_log_attached(None, false);
                state
                    .companion
                    .broadcast_json("companion_state", &state.companion.status_snapshot());
            }
            sleep_interruptible(&stop, poll_interval);
            continue;
        }

        if tailer.is_none()
            && last_discovery.is_none_or(|t| t.elapsed() >= CLIENT_LOG_REDISCOVER_INTERVAL)
        {
            last_discovery = Some(Instant::now());
            tailer = attach_client_log(&state, explicit_path.as_deref());
        }

        if let Some(active) = tailer.as_mut() {
            match active.poll_events() {
                Ok(events) => {
                    for ev in events {
                        if stop.load(Ordering::Relaxed) {
                            break;
                        }
                        handle_client_log_event(&state, ev);
                    }
                }
                Err(err) => {
                    warn!(error = %err, "Client.txt poll failed");
                    state.companion.set_last_error(Some(format!("{err:#}")));
                }
            }
        }

        sleep_interruptible(&stop, poll_interval);
    }
}

fn attach_client_log(
    state: &AppState,
    explicit_path: Option<&std::path::Path>,
) -> Option<ClientLogTailer> {
    let Some(found) = discover_client_txt(explicit_path) else {
        let explicit_str = explicit_path.map(|p| p.display().to_string());
        state
            .companion
            .log_client_txt_missing_once(explicit_str.as_deref());
        state.companion.set_client_log_attached(explicit_str, false);
        return None;
    };

    let path_str = found.display().to_string();
    if let Ok(recent) = read_recent_state(&found, RECENT_STATE_TAIL_BYTES) {
        for (name, class_name) in &recent.known_characters {
            state.companion.remember_ign_class(name, class_name);
        }
        if let (Some(name), Some(class_name)) = (
            recent.character_name.as_deref(),
            recent.class_name.as_deref(),
        ) {
            state.companion.remember_ign_class(name, class_name);
        }
        if let (Some(area_id), Some(area_level)) = (recent.area_id, recent.area_level) {
            state.companion.set_current_zone(CompanionZone {
                timestamp: recent
                    .last_event_timestamp
                    .unwrap_or_else(current_utc_iso8601),
                area_id,
                area_name: recent.area_name,
                area_level,
                inferred_milestone: recent.inferred_milestone,
            });
        }
    }

    match ClientLogTailer::open(&found) {
        Ok(tailer) => {
            info!(target: "poe2lab::companion", path = %path_str, "attached Client.txt tailer");
            state
                .companion
                .set_client_log_attached(Some(path_str), true);
            state
                .companion
                .broadcast_json("companion_state", &state.companion.status_snapshot());
            Some(tailer)
        }
        Err(err) => {
            warn!(path = %path_str, error = %err, "failed to open Client.txt tailer");
            state
                .companion
                .set_client_log_attached(Some(path_str), false);
            state.companion.set_last_error(Some(format!("{err:#}")));
            None
        }
    }
}

/// Process a classified foreground-gated Windows clipboard event against the active character.
pub fn handle_clipboard_event(state: &AppState, event: CompanionClipboardEvent) {
    match event {
        CompanionClipboardEvent::Payload {
            source_app,
            payload,
        } => match payload {
            ClipboardPayload::Poe2Item(raw_text) => {
                let slug = match get_active_character(&state.paths) {
                    Ok(Some(slug)) => slug,
                    Ok(None) => {
                        warn!(target: "poe2lab::companion", "ignored clipboard PoE2 item: no active character selected");
                        return;
                    }
                    Err(err) => {
                        warn!(target: "poe2lab::companion", error = %err, "failed to resolve active character for clipboard item");
                        state.companion.set_last_error(Some(format!("{err:#}")));
                        return;
                    }
                };
                match evaluate_and_record_item_sync(state, &slug, &raw_text, None) {
                    Ok(resp) => {
                        state.companion.clear_clipboard_warning();
                        info!(target: "poe2lab::companion", slug = %slug, item = %resp.record.item_name, verdict = ?resp.verdict, "evaluated clipboard item");
                        state.companion.set_last_error(None);
                        state.companion.broadcast_json(
                            "loot_eval",
                            &json!({
                                "slug": slug,
                                "verdict": resp.verdict,
                                "record": resp.record,
                            }),
                        );
                    }
                    Err(err) => {
                        let msg = api_error_message(&err);
                        warn!(slug = %slug, error = %msg, "companion clipboard item evaluation failed");
                        state.companion.set_last_error(Some(msg));
                    }
                }
            }
            ClipboardPayload::Pob2ShareCode { code, preview } => {
                info!(target: "poe2lab::companion", source_app = source_app.as_deref().unwrap_or(""), class = %preview.class, level = preview.level, passives = preview.passive_count, "detected PoB2 share code");
                let pending = PendingShareCode {
                    code,
                    source_app,
                    preview,
                    detected_at: current_utc_iso8601(),
                };
                state.companion.set_pending_share_code(pending.clone());
                state
                    .companion
                    .broadcast_json("share_code_detected", &pending);
            }
            ClipboardPayload::Ignored => {
                debug!(target: "poe2lab::companion", source_app = source_app.as_deref().unwrap_or(""), "ignored non-PoE2 clipboard payload");
            }
        },
        CompanionClipboardEvent::IgnoredApp(app) => {
            debug!(target: "poe2lab::companion", app = %app, "ignored clipboard from non-PoE2 app");
        }
        CompanionClipboardEvent::Warning(msg) => {
            state.companion.log_clipboard_warning(&msg);
        }
    }
}

/// Process a parsed `Client.txt` event, updating character progression/zone state and broadcasting SSE.
pub fn handle_client_log_event(state: &AppState, event: ClientLogEvent) {
    match event {
        ClientLogEvent::ZoneEntered {
            timestamp,
            area_id,
            area_level,
            inferred_milestone,
        } => {
            let zone = CompanionZone {
                timestamp,
                area_id,
                area_name: None,
                area_level,
                inferred_milestone,
            };
            info!(target: "poe2lab::companion", area_id = %zone.area_id, area_level = zone.area_level, milestone = zone.inferred_milestone.as_deref().unwrap_or(""), "zone entered");
            state.companion.set_current_zone(zone.clone());
            state.companion.broadcast_json("zone_entered", &zone);
        }
        ClientLogEvent::SceneChanged { area_name, .. } => {
            if let Some(zone) = state.companion.update_current_zone_name(area_name) {
                state.companion.broadcast_json("zone_entered", &zone);
            }
        }
        ClientLogEvent::LevelUp {
            timestamp,
            character_name,
            class_name,
            level,
        } => {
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
                warn!(target: "poe2lab::companion", ign = %character_name, class = %class_name, level, "Client.txt level-up did not match any character profile");
                return;
            };
            if level <= profile.current_level {
                return;
            }
            let matched_slug = profile.slug.clone();
            let previous_level = profile.current_level;
            let resources = state.resources();
            let next_milestone = advance_milestone_for_level(
                &resources.milestones,
                &profile.current_milestone,
                level,
            );
            let milestone_updated = next_milestone.is_some();
            let opts = UpdateCharacterOptions {
                current_level: Some(level),
                current_milestone: next_milestone,
                ..Default::default()
            };
            match update_character(&state.paths, &matched_slug, opts) {
                Ok(updated) => {
                    info!(target: "poe2lab::companion", slug = %updated.slug, level = updated.current_level, milestone = %updated.current_milestone, "auto-updated character level from Client.txt");
                    state.invalidate_overview_cache_slug(&matched_slug);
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
                    warn!(slug = %matched_slug, error = %err, "failed to update character level from Client.txt");
                    state.companion.set_last_error(Some(format!("{err:#}")));
                }
            }
        }
        ClientLogEvent::PlayerSlain {
            timestamp,
            character_name,
        } => {
            handle_companion_player_slain(state, timestamp, character_name);
        }
        ClientLogEvent::Connected { .. } => {}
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
