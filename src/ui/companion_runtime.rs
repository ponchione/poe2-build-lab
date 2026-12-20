use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::json;
use tracing::{debug, info, warn};

use crate::character::{get_active_character, load_character};
use crate::config::utc_now_iso8601;
use crate::copilot::{
    ClientLogEvent, ClientLogTailer, ClipboardPayload, CompanionClipboardConfig,
    CompanionClipboardEvent, discover_client_txt, run_companion_clipboard_loop,
};

use super::api::{AppState, api_error_message, evaluate_and_record_item_sync};
use super::companion::{ClipboardMode, CompanionZone, PendingShareCode};
use super::companion_clipboard::handle_companion_clipboard_insight;
use super::companion_death::handle_companion_player_slain;
use super::companion_export::{
    attach_captured_death_screenshot, trigger_companion_live_build_hot_reload,
};
use super::companion_hud::{build_live_equip_hud_toast, build_loot_eval_hud_toast};
use super::companion_progress::{
    apply_owned_log_events, catch_up_character_from_recent_state, handle_companion_level_up,
};
use super::companion_quests::{emit_quest_zone_alert_for_area, handle_npc_dialogue_for_quests};
use super::live_ops::equip_live_item_sync;
use super::live_routes::LiveEquipRequest;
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
            if let Some(captured) = state.companion.poll_death_screenshot_capture(&state.paths) {
                attach_captured_death_screenshot(&state, captured);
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

        if let Some(captured) = state.companion.poll_death_screenshot_capture(&state.paths) {
            attach_captured_death_screenshot(&state, captured);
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
    let (tailer, recent) = match ClientLogTailer::open_with_recent_state(&found) {
        Ok(opened) => opened,
        Err(err) => {
            warn!(path = %path_str, error = %err, "failed to open Client.txt tailer");
            state
                .companion
                .set_client_log_attached(Some(path_str), false);
            state.companion.set_last_error(Some(format!("{err:#}")));
            return None;
        }
    };
    for (name, class_name) in &recent.known_characters {
        state.companion.remember_ign_class(name, class_name);
    }
    if let (Some(name), Some(class_name)) = (
        recent.character_name.as_deref(),
        recent.class_name.as_deref(),
    ) {
        state.companion.remember_ign_class(name, class_name);
    }
    if let (Some(area_id), Some(area_level)) = (recent.area_id.clone(), recent.area_level) {
        let resolved = state.resources().world_areas.resolve(&area_id, area_level);
        let zone = CompanionZone {
            timestamp: recent
                .last_event_timestamp
                .clone()
                .unwrap_or_else(utc_now_iso8601),
            area_id: resolved.area_id.clone(),
            area_name: resolved.area_name.or_else(|| recent.area_name.clone()),
            area_level: resolved.area_level,
            inferred_milestone: resolved
                .inferred_milestone
                .or_else(|| recent.inferred_milestone.clone()),
            act: resolved.act,
            zone_tag: Some(resolved.zone_tag),
            is_town: resolved.is_town,
            loading_duration_ms: None,
        };
        let area_label = zone
            .area_name
            .clone()
            .unwrap_or_else(|| zone.area_id.clone());
        state.companion.set_current_zone(zone.clone());
        emit_quest_zone_alert_for_area(state, &zone.area_id, &area_label, zone.act);
    }
    catch_up_character_from_recent_state(state, &recent);

    info!(target: "poe2lab::companion", path = %path_str, "attached Client.txt tailer");
    state
        .companion
        .set_client_log_attached(Some(path_str), true);
    state
        .companion
        .broadcast_json("companion_state", &state.companion.status_snapshot());
    Some(tailer)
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
                if state.companion.clipboard_mode() == ClipboardMode::Equip {
                    let req = LiveEquipRequest {
                        raw_text: Some(raw_text),
                        ..Default::default()
                    };
                    match equip_live_item_sync(state, &slug, req) {
                        Ok(resp) => {
                            state.companion.clear_clipboard_warning();
                            state.companion.set_last_error(None);
                            state
                                .companion
                                .dispatch_hud_toast(build_live_equip_hud_toast(
                                    resp.item_name.as_deref(),
                                    &resp.slot,
                                    resp.replaced_item.as_deref(),
                                ));
                            info!(target: "poe2lab::companion", slug = %slug, slot = %resp.slot, item = resp.item_name.as_deref().unwrap_or(""), "equipped clipboard item into live.toml");
                        }
                        Err(err) => {
                            let msg = api_error_message(&err);
                            warn!(slug = %slug, error = %msg, "companion clipboard live equip failed");
                            state.companion.set_last_error(Some(msg));
                            state.companion.broadcast_json(
                                "companion_state",
                                &state.companion.status_snapshot(),
                            );
                        }
                    }
                    return;
                }
                match evaluate_and_record_item_sync(state, &slug, &raw_text, None) {
                    Ok(resp) => {
                        state.companion.clear_clipboard_warning();
                        info!(target: "poe2lab::companion", slug = %slug, item = %resp.record.item_name, verdict = ?resp.verdict, "evaluated clipboard item");
                        state.companion.set_last_error(None);
                        state
                            .companion
                            .dispatch_hud_toast(build_loot_eval_hud_toast(
                                &resp.record,
                                &resp.report,
                            ));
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
                        state
                            .companion
                            .broadcast_json("companion_state", &state.companion.status_snapshot());
                    }
                }
            }
            ClipboardPayload::Waystone(_)
            | ClipboardPayload::PrecursorTablet(_)
            | ClipboardPayload::Gem(_)
            | ClipboardPayload::UncutGem(_)
            | ClipboardPayload::Socketable(_) => {
                handle_companion_clipboard_insight(state, payload);
            }
            ClipboardPayload::Pob2ShareCode { code, preview } => {
                info!(target: "poe2lab::companion", source_app = source_app.as_deref().unwrap_or(""), class = %preview.class, level = preview.level, passives = preview.passive_count, "detected PoB2 share code");
                let pending = PendingShareCode {
                    code,
                    source_app,
                    preview,
                    detected_at: utc_now_iso8601(),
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
    let owner = state.log_session().observe(&event);
    if let Some(owner) = owner {
        apply_owned_log_events(state, &owner, vec![event.clone()]);
    }
    match event {
        ClientLogEvent::ZoneEntered {
            timestamp,
            area_id,
            area_level,
            inferred_milestone,
        } => {
            let prev_zone = state.companion.current_zone();
            let resolved = state.resources().world_areas.resolve(&area_id, area_level);
            let zone = CompanionZone {
                timestamp,
                area_id: resolved.area_id,
                area_name: resolved.area_name,
                area_level: resolved.area_level,
                inferred_milestone: resolved.inferred_milestone.or(inferred_milestone),
                act: resolved.act,
                zone_tag: Some(resolved.zone_tag),
                is_town: resolved.is_town,
                loading_duration_ms: None,
            };
            info!(target: "poe2lab::companion", area_id = %zone.area_id, area_level = zone.area_level, milestone = zone.inferred_milestone.as_deref().unwrap_or(""), "zone entered");
            state.companion.set_current_zone(zone.clone());
            state
                .companion
                .dispatch_hud_zone_event(prev_zone.as_ref(), &zone);
            state.companion.broadcast_json("zone_entered", &zone);
            let area_label = zone.area_name.as_deref().unwrap_or(zone.area_id.as_str());
            emit_quest_zone_alert_for_area(state, &zone.area_id, area_label, zone.act);
            if state.companion.auto_install_build()
                && let Some(ms) = zone.inferred_milestone.as_deref()
                && let Ok(Some(slug)) = get_active_character(&state.paths)
                && state.companion.should_auto_install_milestone(&slug, ms)
                && let Ok(profile) = load_character(&state.paths, &slug)
            {
                trigger_companion_live_build_hot_reload(state, &slug, profile.current_level, ms);
            }
        }
        ClientLogEvent::SceneChanged { area_name, .. } => {
            let prev_zone = state.companion.current_zone();
            if let Some(zone) = state.companion.update_current_zone_name(area_name) {
                state
                    .companion
                    .dispatch_hud_zone_event(prev_zone.as_ref(), &zone);
                state.companion.broadcast_json("zone_entered", &zone);
            }
        }
        ClientLogEvent::LoadingScreen {
            area_name,
            duration_ms,
            ..
        } => {
            if let Some(zone) = state
                .companion
                .update_current_zone_loading(area_name, duration_ms)
            {
                state.companion.broadcast_json("zone_entered", &zone);
            }
        }
        ClientLogEvent::LogFileOpened => {
            state.companion.clear_current_zone();
            state
                .companion
                .broadcast_json("companion_state", &state.companion.status_snapshot());
        }
        ClientLogEvent::NpcDialogue { speaker, .. } => {
            handle_npc_dialogue_for_quests(state, &speaker);
        }
        ClientLogEvent::LevelUp {
            timestamp,
            character_name,
            class_name,
            level,
        } => {
            handle_companion_level_up(state, timestamp, character_name, class_name, level);
        }
        ClientLogEvent::PlayerSlain {
            timestamp,
            character_name,
        } => {
            handle_companion_player_slain(state, timestamp, character_name);
        }
        ClientLogEvent::PassiveAllocated {
            string_id, name, ..
        } => {
            info!(target: "poe2lab::companion", string_id = %string_id, name = %name, "passive allocated");
        }
        ClientLogEvent::OtherPlayerSeen { character_name, .. } => {
            debug!(target: "poe2lab::companion", character = %character_name, "other player seen");
        }
        ClientLogEvent::Connected { .. } | ClientLogEvent::AchievementStored { .. } => {}
    }
}
