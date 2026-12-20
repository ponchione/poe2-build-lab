use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::copilot::{ClipboardInsight, Poe2DisplayConfigCheck, QuestZoneAlert, ShareCodePreview};

const MAX_RECENT_INSIGHTS: usize = 20;

use super::companion::CompanionState;
use super::upstream::UpstreamStatus;

impl CompanionState {
    pub fn pending_tree_resync_for(&self, slug: &str) -> Option<PendingTreeResync> {
        self.inner.lock().ok().and_then(|g| {
            g.pending_tree_resync
                .as_ref()
                .filter(|p| p.slug == slug)
                .cloned()
        })
    }

    pub fn offer_tree_resync(
        &self,
        slug: &str,
        timestamp: &str,
        passives: Vec<PendingPassive>,
    ) -> Option<PendingTreeResync> {
        self.inner
            .lock()
            .ok()
            .map(|mut g| g.offer_tree_resync(slug, timestamp, passives))
    }

    pub fn clear_tree_resync_for(&self, slug: &str) -> bool {
        self.inner
            .lock()
            .ok()
            .is_some_and(|mut g| g.clear_tree_resync_for(slug))
    }

    pub fn remove_placed_tree_resync_passives(
        &self,
        slug: &str,
        placed_string_ids: &[String],
    ) -> bool {
        self.inner
            .lock()
            .ok()
            .is_some_and(|mut g| g.remove_placed_tree_resync_passives(slug, placed_string_ids))
    }
}

#[derive(Debug, Default)]
pub(super) struct CompanionInner {
    pub(super) clipboard_mode: ClipboardMode,
    pub(super) client_txt_path: Option<String>,
    pub(super) client_log_attached: bool,
    pub(super) client_log_missing_logged: bool,
    pub(super) last_clipboard_warning: Option<String>,
    pub(super) current_zone: Option<CompanionZone>,
    pub(super) active_quest_zone: Option<QuestZoneAlert>,
    pub(super) pending_share_code: Option<PendingShareCode>,
    pub(super) pending_death: Option<PendingDeath>,
    pub(super) pending_new_character: Option<PendingNewCharacter>,
    pub(super) pending_tree_resync: Option<PendingTreeResync>,
    pub(super) dismissed_new_characters: HashSet<String>,
    pub(super) last_auto_install: Option<BuildAutoInstallEvent>,
    pub(super) last_auto_install_milestones: HashMap<String, String>,
    pub(super) last_error: Option<String>,
    pub(super) recent_insights: Vec<ClipboardInsight>,
    pub(super) known_ign_classes: HashMap<String, String>,
}

impl CompanionInner {
    pub(super) fn update_zone_loading(
        &mut self,
        area_name: String,
        duration_ms: u64,
    ) -> Option<CompanionZone> {
        let zone = self.current_zone.as_mut()?;
        if zone.area_name.is_none() && !area_name.trim().is_empty() {
            zone.area_name = Some(area_name);
        }
        zone.loading_duration_ms = Some(duration_ms);
        Some(zone.clone())
    }

    pub(super) fn clear_pending_death_if_matches(&mut self, death_id: &str) -> bool {
        if self
            .pending_death
            .as_ref()
            .and_then(|p| p.death_id.as_deref())
            == Some(death_id)
        {
            self.pending_death = None;
            return true;
        }
        false
    }

    pub(super) fn remember_ign_class(&mut self, character_name: &str, class_name: &str) {
        let key = character_name.trim().to_ascii_lowercase();
        let val = class_name.trim();
        if !key.is_empty() && !val.is_empty() {
            self.known_ign_classes.insert(key, val.to_string());
        }
    }

    pub(super) fn lookup_ign_class(&self, character_name: &str) -> Option<String> {
        let key = character_name.trim().to_ascii_lowercase();
        self.known_ign_classes.get(&key).cloned()
    }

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

    pub(super) fn offer_tree_resync(
        &mut self,
        slug: &str,
        timestamp: &str,
        passives: Vec<PendingPassive>,
    ) -> PendingTreeResync {
        match self.pending_tree_resync.as_mut() {
            Some(existing) if existing.slug == slug => {
                existing.timestamp = timestamp.to_string();
                for p in passives {
                    if let Some(slot) = existing
                        .passives
                        .iter_mut()
                        .find(|e| e.node_id == p.node_id)
                    {
                        *slot = p;
                    } else {
                        existing.passives.push(p);
                    }
                }
                existing.clone()
            }
            _ => {
                let next = PendingTreeResync {
                    slug: slug.to_string(),
                    timestamp: timestamp.to_string(),
                    passives,
                };
                self.pending_tree_resync = Some(next.clone());
                next
            }
        }
    }

    pub(super) fn clear_tree_resync_for(&mut self, slug: &str) -> bool {
        if self
            .pending_tree_resync
            .as_ref()
            .is_some_and(|p| p.slug == slug)
        {
            self.pending_tree_resync = None;
            return true;
        }
        false
    }

    pub(super) fn remove_placed_tree_resync_passives(
        &mut self,
        slug: &str,
        placed_string_ids: &[String],
    ) -> bool {
        let Some(existing) = self.pending_tree_resync.as_mut() else {
            return false;
        };
        if existing.slug != slug {
            return false;
        }
        let before = existing.passives.len();
        existing.passives.retain(|p| {
            !placed_string_ids
                .iter()
                .any(|sid| sid.eq_ignore_ascii_case(&p.string_id))
        });
        let changed = existing.passives.len() != before;
        if existing.passives.is_empty() {
            self.pending_tree_resync = None;
        }
        changed
    }

    pub(super) fn push_clipboard_insight(&mut self, insight: ClipboardInsight) {
        self.recent_insights.retain(|i| i.id != insight.id);
        self.recent_insights.insert(0, insight);
        if self.recent_insights.len() > MAX_RECENT_INSIGHTS {
            self.recent_insights.truncate(MAX_RECENT_INSIGHTS);
        }
    }

    pub(super) fn set_client_log_attached(&mut self, path: Option<String>, attached: bool) {
        self.client_txt_path = path;
        self.client_log_attached = attached;
        if attached {
            self.client_log_missing_logged = false;
        }
    }

    pub(super) fn mark_client_log_missing_once(&mut self) -> bool {
        if self.client_log_missing_logged {
            return false;
        }
        self.client_log_missing_logged = true;
        true
    }

    pub(super) fn note_clipboard_warning(&mut self, msg: &str) -> bool {
        if self.last_clipboard_warning.as_deref() == Some(msg) {
            return false;
        }
        self.last_clipboard_warning = Some(msg.to_string());
        true
    }

    pub(super) fn update_zone_name(&mut self, area_name: String) -> Option<CompanionZone> {
        let zone = self.current_zone.as_mut()?;
        zone.area_name = Some(area_name);
        Some(zone.clone())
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

/// Clipboard handling mode when the Companion watcher intercepts a PoE 2 `Ctrl+C` item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipboardMode {
    #[default]
    Evaluate,
    Equip,
}

/// Complete JSON snapshot returned by `GET /api/companion`, `POST /api/companion`, and SSE `companion_state`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompanionStatus {
    pub companion_mode: bool,
    pub watch_enabled: bool,
    #[serde(default)]
    pub clipboard_mode: ClipboardMode,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_quest_zone: Option<QuestZoneAlert>,
    pub pending_share_code: Option<PendingShareCode>,
    pub pending_death: Option<PendingDeath>,
    #[serde(default)]
    pub pending_new_character: Option<PendingNewCharacter>,
    pub last_auto_install: Option<BuildAutoInstallEvent>,
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_insights: Vec<ClipboardInsight>,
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
