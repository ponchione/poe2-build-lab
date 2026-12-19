use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, watch};
use tracing::{debug, info, warn};

use crate::copilot::ShareCodePreview;
use crate::eval::UpstreamPins;

use super::hot_reload::generate_boot_id;
use super::upstream::{UpstreamManager, UpstreamStatus};

const SSE_BROADCAST_CAPACITY: usize = 128;

/// Most recent PoE 2 area reported by `Client.txt`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanionZone {
    pub timestamp: String,
    pub area_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area_name: Option<String>,
    pub area_level: u8,
    pub inferred_milestone: Option<String>,
}

/// Detected PoB2 share code awaiting explicit user confirmation before overwriting `live.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingShareCode {
    pub code: String,
    pub source_app: Option<String>,
    pub preview: ShareCodePreview,
    pub detected_at: String,
}

/// Unlogged or recently auto-logged in-game death captured from `Client.txt` `PlayerSlain`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingDeath {
    pub timestamp: String,
    pub character_name: String,
    pub slug: Option<String>,
    pub area_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area_name: Option<String>,
    pub area_level: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub death_id: Option<String>,
}

/// Result of an automatic `.build` export + WSL `BuildPlanner` install after tree save.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildAutoInstallEvent {
    pub slug: String,
    pub ok: bool,
    pub installed_paths: Vec<String>,
    pub error: Option<String>,
}

/// Complete JSON snapshot returned by `GET /api/companion`, `POST /api/companion`, and SSE `companion_state`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompanionStatus {
    pub companion_mode: bool,
    pub watch_enabled: bool,
    pub auto_install_build: bool,
    pub client_log_enabled: bool,
    pub client_txt_path: Option<String>,
    pub client_log_attached: bool,
    pub current_zone: Option<CompanionZone>,
    pub pending_share_code: Option<PendingShareCode>,
    pub pending_death: Option<PendingDeath>,
    pub last_auto_install: Option<BuildAutoInstallEvent>,
    pub last_error: Option<String>,
    pub upstream: UpstreamStatus,
    #[serde(default)]
    pub boot_id: String,
    #[serde(default)]
    pub asset_rev: u64,
}

pub use super::companion_routes::{SnapshotClipboardRequest, UpdateCompanionRequest};

/// Broadcast SSE frame payload.
#[derive(Debug, Clone)]
pub struct CompanionSseEvent {
    pub event: String,
    pub data: String,
}

#[derive(Debug, Default)]
struct CompanionInner {
    client_txt_path: Option<String>,
    client_log_attached: bool,
    client_log_missing_logged: bool,
    last_clipboard_warning: Option<String>,
    current_zone: Option<CompanionZone>,
    pending_share_code: Option<PendingShareCode>,
    pending_death: Option<PendingDeath>,
    last_auto_install: Option<BuildAutoInstallEvent>,
    last_error: Option<String>,
    known_ign_classes: HashMap<String, String>,
}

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
    inner: Mutex<CompanionInner>,
    events_tx: broadcast::Sender<CompanionSseEvent>,
    upstream: Arc<UpstreamManager>,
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
        let handles: Vec<JoinHandle<()>> = self
            .threads
            .lock()
            .map(|mut guard| std::mem::take(&mut *guard))
            .unwrap_or_default();
        for handle in handles {
            let _ = handle.join();
        }
    }

    pub fn status_snapshot(&self) -> CompanionStatus {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        CompanionStatus {
            companion_mode: self.companion_mode.load(Ordering::Relaxed),
            watch_enabled: self.watch_enabled.load(Ordering::Relaxed),
            auto_install_build: self.auto_install_build.load(Ordering::Relaxed),
            client_log_enabled: self.client_log_enabled.load(Ordering::Relaxed),
            client_txt_path: guard.client_txt_path.clone(),
            client_log_attached: guard.client_log_attached,
            current_zone: guard.current_zone.clone(),
            pending_share_code: guard.pending_share_code.clone(),
            pending_death: guard.pending_death.clone(),
            last_auto_install: guard.last_auto_install.clone(),
            last_error: guard.last_error.clone(),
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
        info!(
            target: "poe2lab::companion",
            watch_enabled = ?req.watch_enabled,
            auto_install_build = ?req.auto_install_build,
            client_log_enabled = ?req.client_log_enabled,
            "updated companion settings"
        );
        {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if req.clear_pending_share_code == Some(true) {
                guard.pending_share_code = None;
            }
            if req.clear_pending_death == Some(true) {
                guard.pending_death = None;
            }
        }
        let snap = self.status_snapshot();
        self.broadcast_json("companion_state", &snap);
        snap
    }

    pub fn set_client_log_attached(&self, path: Option<String>, attached: bool) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.client_txt_path = path;
            guard.client_log_attached = attached;
            if attached {
                guard.client_log_missing_logged = false;
            }
        }
    }

    pub fn log_client_txt_missing_once(&self, explicit_path: Option<&str>) {
        if let Ok(mut guard) = self.inner.lock()
            && !guard.client_log_missing_logged
        {
            guard.client_log_missing_logged = true;
            warn!(
                target: "poe2lab::companion",
                explicit_path = explicit_path.unwrap_or(""),
                "Client.txt not found; polling for discovery"
            );
        }
    }

    pub fn log_clipboard_warning(&self, msg: &str) {
        if let Ok(mut guard) = self.inner.lock() {
            if guard.last_clipboard_warning.as_deref() != Some(msg) {
                guard.last_clipboard_warning = Some(msg.to_string());
                warn!(target: "poe2lab::companion", warning = %msg, "clipboard watcher warning");
            } else {
                debug!(target: "poe2lab::companion", warning = %msg, "clipboard watcher warning");
            }
        }
    }

    pub fn clear_clipboard_warning(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.last_clipboard_warning = None;
        }
    }

    pub fn set_current_zone(&self, zone: CompanionZone) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.current_zone = Some(zone);
        }
    }

    pub fn update_current_zone_name(&self, area_name: String) -> Option<CompanionZone> {
        let mut guard = self.inner.lock().ok()?;
        let zone = guard.current_zone.as_mut()?;
        zone.area_name = Some(area_name);
        Some(zone.clone())
    }

    pub fn current_zone(&self) -> Option<CompanionZone> {
        self.inner
            .lock()
            .ok()
            .and_then(|guard| guard.current_zone.clone())
    }

    pub fn set_pending_share_code(&self, pending: PendingShareCode) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.pending_share_code = Some(pending);
        }
    }

    pub fn pending_share_code(&self) -> Option<PendingShareCode> {
        self.inner
            .lock()
            .ok()
            .and_then(|guard| guard.pending_share_code.clone())
    }

    pub fn clear_pending_share_code(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.pending_share_code = None;
        }
    }

    pub fn set_pending_death(&self, pending: PendingDeath) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.pending_death = Some(pending);
        }
    }

    pub fn clear_pending_death_if_matches(&self, death_id: &str) -> bool {
        if let Ok(mut guard) = self.inner.lock()
            && guard
                .pending_death
                .as_ref()
                .and_then(|p| p.death_id.as_deref())
                == Some(death_id)
        {
            guard.pending_death = None;
            return true;
        }
        false
    }

    pub fn record_auto_install(&self, event: BuildAutoInstallEvent) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.last_auto_install = Some(event.clone());
        }
        self.broadcast_json("build_auto_installed", &event);
    }

    pub fn set_last_error(&self, err: Option<String>) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.last_error = err;
        }
    }

    pub fn remember_ign_class(&self, character_name: &str, class_name: &str) {
        let key = character_name.trim().to_ascii_lowercase();
        let val = class_name.trim();
        if !key.is_empty()
            && !val.is_empty()
            && let Ok(mut guard) = self.inner.lock()
        {
            guard.known_ign_classes.insert(key, val.to_string());
        }
    }

    pub fn lookup_ign_class(&self, character_name: &str) -> Option<String> {
        let key = character_name.trim().to_ascii_lowercase();
        self.inner
            .lock()
            .ok()
            .and_then(|guard| guard.known_ign_classes.get(&key).cloned())
    }

    pub fn broadcast_json<T: Serialize>(&self, event_name: &str, payload: &T) {
        if let Ok(data) = serde_json::to_string(payload) {
            let _ = self.events_tx.send(CompanionSseEvent {
                event: event_name.to_string(),
                data,
            });
        }
    }
}
