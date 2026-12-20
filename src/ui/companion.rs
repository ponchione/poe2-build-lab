use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use serde::Serialize;
use tokio::sync::{broadcast, watch};
use tracing::{debug, info, warn};

use crate::config::WorkspacePaths;
use crate::copilot::{
    CapturedDeathScreenshot, DEATH_SCREENSHOT_WINDOW_SECS, DeathScreenshotWatcher,
    HudOverlayBridge, HudToastMessage, QuestZoneAlert, discover_screenshots_dir,
};
use crate::eval::UpstreamPins;

use super::companion_hud::{CompanionHudManager, HudTestResponse};
pub use super::companion_routes::{SnapshotClipboardRequest, UpdateCompanionRequest};
use super::companion_types::CompanionInner;
pub use super::companion_types::{
    BuildAutoInstallEvent, ClipboardMode, CompanionSseEvent, CompanionStatus, CompanionZone,
    PendingDeath, PendingNewCharacter, PendingPassive, PendingShareCode, PendingTreeResync,
};
use super::hot_reload::generate_boot_id;
use super::upstream::UpstreamManager;

const SSE_BROADCAST_CAPACITY: usize = 128;

/// Shared companion runtime state, SSE event broadcaster, and cooperative shutdown coordinator.
pub struct CompanionState {
    boot_id: String,
    asset_rev: AtomicU64,
    companion_mode: AtomicBool,
    watch_enabled: AtomicBool,
    watch_paused: Arc<AtomicBool>,
    auto_install_build: AtomicBool,
    client_log_enabled: AtomicBool,
    stop_flag: Arc<AtomicBool>,
    pub(super) inner: Mutex<CompanionInner>,
    events_tx: broadcast::Sender<CompanionSseEvent>,
    upstream: Arc<UpstreamManager>,
    hud: CompanionHudManager,
    screenshot_watcher: Mutex<DeathScreenshotWatcher>,
    shutdown_tx: watch::Sender<bool>,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

impl CompanionState {
    pub fn new(pins: &UpstreamPins) -> Self {
        let (events_tx, _) = broadcast::channel(SSE_BROADCAST_CAPACITY);
        let (shutdown_tx, _) = watch::channel(false);
        let (boot_id, initial_rev) = generate_boot_id();
        Self {
            boot_id,
            asset_rev: AtomicU64::new(initial_rev),
            companion_mode: AtomicBool::new(false),
            watch_enabled: AtomicBool::new(false),
            watch_paused: Arc::new(AtomicBool::new(true)),
            auto_install_build: AtomicBool::new(false),
            client_log_enabled: AtomicBool::new(false),
            stop_flag: Arc::new(AtomicBool::new(false)),
            inner: Mutex::new(CompanionInner::default()),
            events_tx,
            upstream: Arc::new(UpstreamManager::new(pins)),
            hud: CompanionHudManager::new(),
            screenshot_watcher: Mutex::new(DeathScreenshotWatcher::new()),
            shutdown_tx,
            threads: Mutex::new(Vec::new()),
        }
    }

    pub fn boot_id(&self) -> &str {
        &self.boot_id
    }

    pub fn asset_rev(&self) -> u64 {
        self.asset_rev.load(Ordering::Relaxed)
    }

    pub fn bump_asset_rev(&self) -> u64 {
        self.asset_rev.fetch_add(1, Ordering::Relaxed) + 1
    }

    pub fn upstream(&self) -> &Arc<UpstreamManager> {
        &self.upstream
    }

    pub fn auto_install_build(&self) -> bool {
        self.auto_install_build.load(Ordering::Relaxed)
    }

    pub fn set_auto_install_build(&self, enabled: bool) {
        self.auto_install_build.store(enabled, Ordering::Relaxed);
    }

    pub fn client_log_enabled(&self) -> bool {
        self.client_log_enabled.load(Ordering::Relaxed)
    }

    fn with_inner<R>(&self, f: impl FnOnce(&CompanionInner) -> R) -> Option<R> {
        self.inner.lock().ok().map(|g| f(&g))
    }

    fn with_inner_mut<R>(&self, f: impl FnOnce(&mut CompanionInner) -> R) -> Option<R> {
        self.inner.lock().ok().map(|mut g| f(&mut g))
    }

    pub fn clipboard_mode(&self) -> ClipboardMode {
        self.with_inner(|g| g.clipboard_mode)
            .unwrap_or(ClipboardMode::Evaluate)
    }

    pub fn stop_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.stop_flag)
    }

    pub fn watch_paused_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.watch_paused)
    }

    pub fn mark_companion_mode(&self, auto_install_build: bool) {
        self.companion_mode.store(true, Ordering::Relaxed);
        self.watch_enabled.store(true, Ordering::Relaxed);
        self.watch_paused.store(false, Ordering::Relaxed);
        self.client_log_enabled.store(true, Ordering::Relaxed);
        self.auto_install_build
            .store(auto_install_build, Ordering::Relaxed);
        self.hud.enable_companion_defaults();
    }

    pub fn register_thread(&self, handle: JoinHandle<()>) {
        if let Ok(mut guard) = self.threads.lock() {
            guard.push(handle);
        }
    }

    pub fn request_shutdown(&self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        self.watch_paused.store(true, Ordering::Relaxed);
        let _ = self.shutdown_tx.send(true);
    }

    pub fn subscribe_shutdown(&self) -> watch::Receiver<bool> {
        self.shutdown_tx.subscribe()
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<CompanionSseEvent> {
        self.events_tx.subscribe()
    }

    pub async fn wait_for_shutdown(&self) {
        let mut rx = self.shutdown_tx.subscribe();
        if *rx.borrow() {
            return;
        }
        while rx.changed().await.is_ok() {
            if *rx.borrow() {
                return;
            }
        }
    }

    pub fn join_background_threads(&self) {
        self.request_shutdown();
        self.hud.shutdown();
        let handles: Vec<JoinHandle<()>> = self
            .threads
            .lock()
            .map(|mut guard| std::mem::take(&mut *guard))
            .unwrap_or_default();
        for handle in handles {
            let _ = handle.join();
        }
    }

    pub fn dispatch_hud_toast(&self, toast: HudToastMessage) -> bool {
        self.hud.dispatch_toast(toast)
    }

    pub fn dispatch_hud_zone_event(
        &self,
        prev: Option<&CompanionZone>,
        zone: &CompanionZone,
    ) -> bool {
        self.hud.dispatch_zone_event(prev, zone)
    }

    pub fn dispatch_hud_test(&self, corner: Option<&str>) -> HudTestResponse {
        self.hud.dispatch_test(corner)
    }

    pub fn replace_hud_bridge(&self, bridge: HudOverlayBridge) {
        self.hud.replace_bridge(bridge);
    }

    pub fn status_snapshot(&self) -> CompanionStatus {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        CompanionStatus {
            companion_mode: self.companion_mode.load(Ordering::Relaxed),
            watch_enabled: self.watch_enabled.load(Ordering::Relaxed),
            clipboard_mode: guard.clipboard_mode,
            auto_install_build: self.auto_install_build.load(Ordering::Relaxed),
            client_log_enabled: self.client_log_enabled.load(Ordering::Relaxed),
            hud_overlay_enabled: self.hud.hud_overlay_enabled(),
            audio_cues_enabled: self.hud.audio_cues_enabled(),
            hud_corner: self.hud.hud_corner().as_str().to_string(),
            hud_backend_available: self.hud.hud_backend_available(),
            poe2_display: self.hud.poe2_display(),
            client_txt_path: guard.client_txt_path.clone(),
            client_log_attached: guard.client_log_attached,
            current_zone: guard.current_zone.clone(),
            active_quest_zone: guard.active_quest_zone.clone(),
            pending_share_code: guard.pending_share_code.clone(),
            pending_death: guard.pending_death.clone(),
            pending_new_character: guard.pending_new_character.clone(),
            last_auto_install: guard.last_auto_install.clone(),
            last_error: guard.last_error.clone(),
            recent_insights: guard.recent_insights.clone(),
            upstream: self.upstream.status(),
            boot_id: self.boot_id.clone(),
            asset_rev: self.asset_rev.load(Ordering::Relaxed),
        }
    }

    pub fn apply_update(&self, req: &UpdateCompanionRequest) -> CompanionStatus {
        if let Some(enabled) = req.watch_enabled {
            self.watch_enabled.store(enabled, Ordering::Relaxed);
            self.watch_paused.store(!enabled, Ordering::Relaxed);
        }
        if let Some(enabled) = req.auto_install_build {
            self.auto_install_build.store(enabled, Ordering::Relaxed);
        }
        if let Some(enabled) = req.client_log_enabled {
            self.client_log_enabled.store(enabled, Ordering::Relaxed);
        }
        self.hud.apply_settings(
            req.hud_overlay_enabled,
            req.audio_cues_enabled,
            req.hud_corner.as_deref(),
        );
        info!(
            target: "poe2lab::companion",
            watch_enabled = ?req.watch_enabled,
            auto_install_build = ?req.auto_install_build,
            client_log_enabled = ?req.client_log_enabled,
            hud_overlay_enabled = ?req.hud_overlay_enabled,
            audio_cues_enabled = ?req.audio_cues_enabled,
            hud_corner = ?req.hud_corner,
            "updated companion settings"
        );
        {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(mode) = req.clipboard_mode {
                guard.clipboard_mode = mode;
            }
            if req.clear_pending_share_code == Some(true) {
                guard.pending_share_code = None;
            }
            if req.clear_pending_death == Some(true) {
                guard.pending_death = None;
            }
            if req.dismiss_pending_new_character == Some(true) {
                guard.dismiss_pending_new_character();
            }
        }
        let snap = self.status_snapshot();
        self.broadcast_json("companion_state", &snap);
        snap
    }

    pub fn set_client_log_attached(&self, path: Option<String>, attached: bool) {
        self.with_inner_mut(|g| g.set_client_log_attached(path, attached));
    }

    pub fn log_client_txt_missing_once(&self, explicit_path: Option<&str>) {
        if self.with_inner_mut(|g| g.mark_client_log_missing_once()) == Some(true) {
            warn!(target: "poe2lab::companion", explicit_path = explicit_path.unwrap_or(""), "Client.txt not found; polling for discovery");
        }
    }

    pub fn log_clipboard_warning(&self, msg: &str) {
        if let Some(first) = self.with_inner_mut(|g| g.note_clipboard_warning(msg)) {
            if first {
                warn!(target: "poe2lab::companion", warning = %msg, "clipboard watcher warning");
            } else {
                debug!(target: "poe2lab::companion", warning = %msg, "clipboard watcher warning");
            }
        }
    }

    pub fn clear_clipboard_warning(&self) {
        self.with_inner_mut(|g| g.last_clipboard_warning = None);
    }

    pub fn set_current_zone(&self, zone: CompanionZone) {
        self.with_inner_mut(|g| g.current_zone = Some(zone));
    }

    pub fn clear_current_zone(&self) {
        self.with_inner_mut(|g| {
            g.current_zone = None;
            g.active_quest_zone = None;
        });
    }

    pub fn set_active_quest_zone(&self, alert: Option<QuestZoneAlert>) {
        self.with_inner_mut(|g| g.active_quest_zone = alert);
    }

    pub fn update_current_zone_name(&self, area_name: String) -> Option<CompanionZone> {
        self.with_inner_mut(|g| g.update_zone_name(area_name))?
    }

    pub fn update_current_zone_loading(
        &self,
        area_name: String,
        duration_ms: u64,
    ) -> Option<CompanionZone> {
        self.with_inner_mut(|g| g.update_zone_loading(area_name, duration_ms))?
    }

    pub fn should_auto_install_milestone(&self, slug: &str, milestone: &str) -> bool {
        self.with_inner(|g| {
            g.last_auto_install_milestones.get(slug).map(String::as_str) != Some(milestone)
        })
        .unwrap_or(false)
    }

    pub fn note_auto_install_milestone(&self, slug: &str, milestone: &str) {
        self.with_inner_mut(|g| {
            g.last_auto_install_milestones
                .insert(slug.to_string(), milestone.to_string());
        });
    }

    pub fn arm_death_screenshot_watch(
        &self,
        slug: String,
        death_id: String,
        explicit_dir: Option<PathBuf>,
    ) {
        let Some(dir) = discover_screenshots_dir(explicit_dir.as_deref()) else {
            return;
        };
        if let Ok(mut watcher) = self.screenshot_watcher.lock() {
            watcher.arm(
                slug,
                death_id,
                dir,
                Duration::from_secs(DEATH_SCREENSHOT_WINDOW_SECS),
            );
        }
    }

    pub fn poll_death_screenshot_capture(
        &self,
        paths: &WorkspacePaths,
    ) -> Option<CapturedDeathScreenshot> {
        self.screenshot_watcher
            .lock()
            .ok()
            .and_then(|mut w| w.poll_capture(paths).ok().flatten())
    }

    pub fn current_zone(&self) -> Option<CompanionZone> {
        self.with_inner(|g| g.current_zone.clone())?
    }

    pub fn set_pending_share_code(&self, pending: PendingShareCode) {
        self.with_inner_mut(|g| g.pending_share_code = Some(pending));
    }

    pub fn pending_share_code(&self) -> Option<PendingShareCode> {
        self.with_inner(|g| g.pending_share_code.clone())?
    }

    pub fn clear_pending_share_code(&self) {
        self.with_inner_mut(|g| g.pending_share_code = None);
    }

    pub fn set_pending_death(&self, pending: PendingDeath) {
        self.with_inner_mut(|g| g.pending_death = Some(pending));
    }

    pub fn clear_pending_death_if_matches(&self, death_id: &str) -> bool {
        self.with_inner_mut(|g| g.clear_pending_death_if_matches(death_id))
            .unwrap_or(false)
    }

    pub fn record_auto_install(&self, event: BuildAutoInstallEvent) {
        self.with_inner_mut(|g| g.last_auto_install = Some(event.clone()));
        self.broadcast_json("build_auto_installed", &event);
    }

    pub fn set_last_error(&self, err: Option<String>) {
        self.with_inner_mut(|g| g.last_error = err);
    }

    pub fn remember_ign_class(&self, character_name: &str, class_name: &str) {
        self.with_inner_mut(|g| g.remember_ign_class(character_name, class_name));
    }

    pub fn lookup_ign_class(&self, character_name: &str) -> Option<String> {
        self.with_inner(|g| g.lookup_ign_class(character_name))?
    }

    pub fn broadcast_json<T: Serialize>(&self, event_name: &str, payload: &T) {
        if let Ok(data) = serde_json::to_string(payload) {
            let _ = self.events_tx.send(CompanionSseEvent {
                event: event_name.to_string(),
                data,
            });
        }
    }

    pub(crate) fn broadcast_hot_reload(
        &self,
        kind: &str,
        slug: Option<String>,
        paths: Vec<String>,
    ) -> u64 {
        let rev = self.bump_asset_rev();
        self.broadcast_json(
            "hot_reload",
            &super::hot_reload::HotReloadEvent {
                kind: kind.to_string(),
                rev,
                boot_id: self.boot_id.clone(),
                slug,
                paths,
            },
        );
        rev
    }
}
