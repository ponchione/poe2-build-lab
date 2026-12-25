use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::copilot::{Poe2DisplayConfigCheck, ResolvedZone, ShareCodePreview};

use super::companion::CompanionState;
use super::item_scan::ScanMemory;
use super::upstream::UpstreamStatus;

impl CompanionState {
    pub fn pending_tree_resync_for(&self, slug: &str) -> Option<PendingTreeResync> {
        let inner = self.inner();
        let pending = inner.pending_tree_resync.as_ref();
        pending.filter(|p| p.slug == slug).cloned()
    }

    pub fn offer_tree_resync(&self, slug: &str, timestamp: &str, passives: Vec<PendingPassive>) {
        let mut inner = self.inner();
        let Some(existing) = inner
            .pending_tree_resync
            .as_mut()
            .filter(|p| p.slug == slug)
        else {
            inner.pending_tree_resync = Some(PendingTreeResync {
                slug: slug.to_string(),
                timestamp: timestamp.to_string(),
                passives,
            });
            return;
        };
        existing.timestamp = timestamp.to_string();
        for passive in passives {
            match existing
                .passives
                .iter_mut()
                .find(|e| e.node_id == passive.node_id)
            {
                Some(slot) => *slot = passive,
                None => existing.passives.push(passive),
            }
        }
    }

    pub fn clear_tree_resync_for(&self, slug: &str) {
        self.inner().pending_tree_resync.take_if(|p| p.slug == slug);
    }

    pub fn remove_placed_tree_resync_passives(&self, slug: &str, placed_string_ids: &[String]) {
        let mut inner = self.inner();
        let pending = inner.pending_tree_resync.as_mut();
        if let Some(pending) = pending.filter(|p| p.slug == slug) {
            pending.passives.retain(|p| {
                !placed_string_ids
                    .iter()
                    .any(|sid| sid.eq_ignore_ascii_case(&p.string_id))
            });
            if pending.passives.is_empty() {
                inner.pending_tree_resync = None;
            }
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct CompanionInner {
    pub(super) scan: ScanMemory,
    pub(super) client_txt_path: Option<String>,
    pub(super) client_log_attached: bool,
    pub(super) client_log_missing_logged: bool,
    pub(super) last_clipboard_warning: Option<String>,
    pub(super) current_zone: Option<CompanionZone>,
    pub(super) pending_share_code: Option<PendingShareCode>,
    pub(super) pending_new_character: Option<PendingNewCharacter>,
    pub(super) pending_tree_resync: Option<PendingTreeResync>,
    pub(super) dismissed_new_characters: HashSet<String>,
    pub(super) last_auto_install: Option<BuildAutoInstallEvent>,
    pub(super) last_auto_install_milestones: HashMap<String, String>,
    pub(super) last_error: Option<String>,
    pub(super) known_ign_classes: HashMap<String, String>,
}

impl CompanionInner {
    pub(super) fn offer_new_character(&mut self, offer: PendingNewCharacter) -> bool {
        let key = offer.character_name.trim().to_ascii_lowercase();
        if self.dismissed_new_characters.contains(&key)
            || self.pending_new_character.as_ref() == Some(&offer)
        {
            return false;
        }
        self.pending_new_character = Some(offer);
        true
    }

    pub(super) fn dismiss_pending_new_character(&mut self) {
        if let Some(offer) = self.pending_new_character.take() {
            self.dismissed_new_characters
                .insert(offer.character_name.trim().to_ascii_lowercase());
        }
    }
}

/// Most recent PoE 2 area reported by `Client.txt`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanionZone {
    pub timestamp: String,
    pub area_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area_name: Option<String>,
    pub area_level: u8,
    pub inferred_milestone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub act: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone_tag: Option<String>,
    #[serde(default)]
    pub is_town: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loading_duration_ms: Option<u64>,
}

impl CompanionZone {
    pub(super) fn new(timestamp: String, resolved: ResolvedZone) -> Self {
        Self {
            timestamp,
            area_id: resolved.area_id,
            area_name: resolved.area_name,
            area_level: resolved.area_level,
            inferred_milestone: resolved.inferred_milestone,
            act: resolved.act,
            zone_tag: Some(resolved.zone_tag),
            is_town: resolved.is_town,
            loading_duration_ms: None,
        }
    }

    pub(super) fn label(&self) -> &str {
        self.area_name.as_deref().unwrap_or(&self.area_id)
    }
}

/// Detected PoB2 share code awaiting explicit user confirmation before overwriting `live.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingShareCode {
    pub code: String,
    pub source_app: Option<String>,
    pub preview: ShareCodePreview,
    pub detected_at: String,
}

/// Character leveling in `Client.txt` that no profile owns, offered for one-click tracking.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingNewCharacter {
    pub character_name: String,
    pub class_name: String,
    pub level: u8,
    pub timestamp: String,
}

/// Passive allocations logged by `Client.txt` that did not fit on the live tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingTreeResync {
    pub slug: String,
    pub timestamp: String,
    pub passives: Vec<PendingPassive>,
}

/// Single logged passive allocation awaiting a Tree view refund fix or PoB2 code resync.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingPassive {
    pub node_id: u32,
    pub string_id: String,
    pub name: String,
    pub reason: String,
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
    #[serde(default)]
    pub hud_overlay_enabled: bool,
    #[serde(default)]
    pub audio_cues_enabled: bool,
    #[serde(default)]
    pub hud_corner: String,
    #[serde(default)]
    pub hud_backend_available: bool,
    #[serde(default)]
    pub poe2_display: Poe2DisplayConfigCheck,
    pub client_txt_path: Option<String>,
    pub client_log_attached: bool,
    pub current_zone: Option<CompanionZone>,
    pub pending_share_code: Option<PendingShareCode>,
    #[serde(default)]
    pub pending_new_character: Option<PendingNewCharacter>,
    pub last_auto_install: Option<BuildAutoInstallEvent>,
    pub last_error: Option<String>,
    pub upstream: UpstreamStatus,
    #[serde(default)]
    pub boot_id: String,
    #[serde(default)]
    pub asset_rev: u64,
}

/// Broadcast SSE frame payload.
#[derive(Debug, Clone)]
pub struct CompanionSseEvent {
    pub event: String,
    pub data: String,
}
