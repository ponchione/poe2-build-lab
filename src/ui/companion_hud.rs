use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use axum::Json;
use axum::extract::State;
use serde::{Deserialize, Serialize};

use crate::copilot::{
    DEFAULT_HUD_OPACITY, HudCorner, HudDispatchOptions, HudOverlayBridge, HudToastMessage,
    Poe2DisplayConfigCheck, default_hud_test_toast, discover_poe2_display_config,
};

use super::api::AppState;
use super::companion::CompanionZone;
pub use super::companion_hud_events::{
    build_clipboard_insight_hud_toast, build_item_failed_hud_toast, build_quest_zone_hud_toast,
    build_saved_hud_toast,
};
pub use super::companion_hud_format::{
    build_death_hud_toast, build_loot_eval_hud_toast, build_zone_hud_toast,
};
pub use super::companion_hud_level::build_level_up_hud_toast;
use super::lock_unpoisoned;
use crate::character::validate::non_empty_trimmed;

/// Request payload for `POST /api/companion/hud-test`.
#[derive(Debug, Default, Deserialize)]
pub struct HudTestRequest {
    #[serde(default)]
    pub corner: Option<String>,
}

/// Response payload for `POST /api/companion/hud-test`.
#[derive(Debug, Clone, Serialize)]
pub struct HudTestResponse {
    pub ok: bool,
    pub dispatched: bool,
    pub backend_available: bool,
    pub corner: String,
    pub play_browser_chime: bool,
    pub toast: HudToastMessage,
}

#[derive(Debug, Default)]
struct AnnouncedZone {
    area_id: String,
    had_name: bool,
}

/// Thread-safe companion HUD overlay settings, display check cache, and non-blocking bridge owner.
pub struct CompanionHudManager {
    hud_overlay_enabled: AtomicBool,
    audio_cues_enabled: AtomicBool,
    hud_corner: Mutex<HudCorner>,
    poe2_display: Mutex<Option<Poe2DisplayConfigCheck>>,
    bridge: Mutex<HudOverlayBridge>,
    last_announced_zone: Mutex<Option<AnnouncedZone>>,
}

impl Default for CompanionHudManager {
    fn default() -> Self {
        Self::new()
    }
}

impl CompanionHudManager {
    pub fn new() -> Self {
        Self {
            hud_overlay_enabled: AtomicBool::new(false),
            audio_cues_enabled: AtomicBool::new(false),
            hud_corner: Mutex::new(HudCorner::TopRight),
            poe2_display: Mutex::new(None),
            bridge: Mutex::new(HudOverlayBridge::new()),
            last_announced_zone: Mutex::new(None),
        }
    }

    pub fn hud_overlay_enabled(&self) -> bool {
        self.hud_overlay_enabled.load(Ordering::Relaxed)
    }

    pub fn audio_cues_enabled(&self) -> bool {
        self.audio_cues_enabled.load(Ordering::Relaxed)
    }

    pub fn hud_corner(&self) -> HudCorner {
        *lock_unpoisoned(&self.hud_corner)
    }

    pub fn hud_backend_available(&self) -> bool {
        lock_unpoisoned(&self.bridge).is_backend_available()
    }

    pub fn poe2_display(&self) -> Poe2DisplayConfigCheck {
        let mut guard = lock_unpoisoned(&self.poe2_display);
        guard
            .get_or_insert_with(discover_poe2_display_config)
            .clone()
    }

    pub fn enable_companion_defaults(&self) {
        self.hud_overlay_enabled.store(true, Ordering::Relaxed);
        self.audio_cues_enabled.store(true, Ordering::Relaxed);
    }

    pub fn apply_settings(
        &self,
        hud_overlay: Option<bool>,
        audio_cues: Option<bool>,
        hud_corner: Option<&str>,
    ) {
        if let Some(enabled) = hud_overlay {
            self.hud_overlay_enabled.store(enabled, Ordering::Relaxed);
        }
        if let Some(enabled) = audio_cues {
            self.audio_cues_enabled.store(enabled, Ordering::Relaxed);
        }
        if let Some(raw_corner) = hud_corner
            && let Some(parsed) = HudCorner::parse(raw_corner)
        {
            *lock_unpoisoned(&self.hud_corner) = parsed;
        }
    }

    pub fn replace_bridge(&self, next: HudOverlayBridge) {
        let mut guard = lock_unpoisoned(&self.bridge);
        guard.shutdown();
        *guard = next;
    }

    pub fn dispatch_toast(&self, toast: HudToastMessage) -> bool {
        let show_visual = self.hud_overlay_enabled();
        let play_audio = self.audio_cues_enabled();
        if !show_visual && !play_audio {
            return false;
        }
        let opts = HudDispatchOptions {
            show_visual,
            play_audio,
            corner: self.hud_corner(),
            opacity: DEFAULT_HUD_OPACITY,
        };
        lock_unpoisoned(&self.bridge).dispatch(toast, opts)
    }

    pub fn dispatch_zone_event(&self, prev: Option<&CompanionZone>, zone: &CompanionZone) -> bool {
        let mut guard = lock_unpoisoned(&self.last_announced_zone);
        let has_name = non_empty_trimmed(zone.area_name.as_deref()).is_some();
        let announced = guard.as_ref().filter(|last| last.area_id == zone.area_id);
        let is_name_refresh = announced.is_some_and(|last| !last.had_name && has_name);
        if announced.is_some() && !is_name_refresh {
            return false;
        }
        let Some(mut toast) = build_zone_hud_toast(prev, zone, is_name_refresh) else {
            return false;
        };
        if is_name_refresh {
            toast.chime = None;
        }
        *guard = Some(AnnouncedZone {
            area_id: zone.area_id.clone(),
            had_name: has_name,
        });
        drop(guard);
        self.dispatch_toast(toast)
    }

    pub fn dispatch_test(&self, corner_override: Option<&str>) -> HudTestResponse {
        let corner = corner_override
            .and_then(HudCorner::parse)
            .unwrap_or_else(|| self.hud_corner());
        let hud_on = self.hud_overlay_enabled();
        let audio_on = self.audio_cues_enabled();
        let show_visual = hud_on || !audio_on;
        let play_audio = audio_on || !hud_on;
        let toast = default_hud_test_toast();
        let opts = HudDispatchOptions {
            show_visual,
            play_audio,
            corner,
            opacity: DEFAULT_HUD_OPACITY,
        };
        let (backend_available, dispatched) = {
            let guard = lock_unpoisoned(&self.bridge);
            (
                guard.is_backend_available(),
                guard.dispatch(toast.clone(), opts),
            )
        };
        HudTestResponse {
            ok: true,
            dispatched,
            backend_available,
            corner: corner.as_str().to_string(),
            play_browser_chime: play_audio && !backend_available,
            toast,
        }
    }

    pub fn shutdown(&self) {
        lock_unpoisoned(&self.bridge).shutdown();
    }
}

/// `POST /api/companion/hud-test` — Dispatch a preview HUD toast and sound cue in one click.
pub async fn post_companion_hud_test(
    State(state): State<Arc<AppState>>,
    Json(body): Json<HudTestRequest>,
) -> Json<HudTestResponse> {
    Json(state.companion.hud.dispatch_test(body.corner.as_deref()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::copilot::HudChime;

    #[test]
    fn hud_manager_toggles_corner_dispatches_preview_and_deduplicates_zone_refresh() {
        let mgr = CompanionHudManager::new();
        let (bridge, log) = HudOverlayBridge::new_recording();
        mgr.replace_bridge(bridge);
        mgr.apply_settings(Some(true), Some(true), Some("bottom_left"));
        let test_resp = mgr.dispatch_test(None);
        assert!(test_resp.ok && test_resp.dispatched);
        assert_eq!(test_resp.corner, "bottom_left");

        let unnamed = CompanionZone {
            timestamp: "2026/12/19 16:00:00".to_string(),
            area_id: "G2_3".to_string(),
            area_name: None,
            area_level: 28,
            inferred_milestone: Some("act2".to_string()),
            act: Some(2),
            zone_tag: None,
            is_town: false,
            loading_duration_ms: None,
        };
        let named = CompanionZone {
            area_name: Some("Vastiri Outskirts".to_string()),
            ..unnamed.clone()
        };
        assert!(mgr.dispatch_zone_event(None, &unnamed));
        assert!(mgr.dispatch_zone_event(Some(&unnamed), &named));
        assert!(!mgr.dispatch_zone_event(Some(&named), &named));
        let entries = log.lock().unwrap();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[1].0.chime, Some(HudChime::Quest));
        assert_eq!(entries[2].0.chime, None);
        assert_eq!(entries[2].0.title, "Vastiri Outskirts");
    }
}
