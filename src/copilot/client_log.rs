use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Seek, SeekFrom};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

pub use super::client_log_discover::{
    CLIENT_TXT_ENV, DEFAULT_STEAM_VDF_PATH, discover_client_txt, discover_client_txt_with,
    parse_steam_library_folders_vdf,
};
use super::client_log_parse::is_valid_scene_name;
pub use super::client_log_parse::{infer_milestone_from_area, parse_client_log_line};

pub const RECENT_STATE_TAIL_BYTES: u64 = 4 * 1024 * 1024;

/// Structured live-game events parsed from Path of Exile 2 v1.0 `Client.txt`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ClientLogEvent {
    LevelUp {
        timestamp: String,
        character_name: String,
        class_name: String,
        level: u8,
    },
    ZoneEntered {
        timestamp: String,
        area_id: String,
        area_level: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        inferred_milestone: Option<String>,
    },
    SceneChanged {
        timestamp: String,
        area_name: String,
    },
    LoadingScreen {
        timestamp: String,
        area_name: String,
        duration_ms: u64,
    },
    LogFileOpened,
    NpcDialogue {
        timestamp: String,
        speaker: String,
        text: String,
    },
    PlayerSlain {
        timestamp: String,
        character_name: String,
    },
    /// Another player joined or left the area (`: <name> has joined the area.`).
    OtherPlayerSeen {
        timestamp: String,
        character_name: String,
    },
    /// The player allocated a passive (`Successfully allocated passive skill id: <id>, name: <name>`).
    /// The line names no character; see [`ClientLogSession`].
    PassiveAllocated {
        timestamp: String,
        string_id: String,
        name: String,
    },
    /// A Steam achievement was stored (`Achivement stored: <id>`, the game's spelling). The line
    /// names no character; see [`ClientLogSession`].
    AchievementStored {
        timestamp: String,
        achievement_id: String,
    },
    Connected {
        timestamp: String,
        host: String,
    },
}

/// Recent live-game state reconstructed from the tail of `Client.txt` without replaying deaths.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientLogRecentState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area_level: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inferred_milestone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_connected_host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_event_timestamp: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub known_characters: Vec<(String, String)>,
    /// Level-ups, zone entries, passive allocations, other-player, login and session markers from
    /// the tail, in order, for attributing them to characters with a [`ClientLogSession`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<ClientLogEvent>,
    /// Byte offset the tail was read up to, where a [`ClientLogTailer`] continues without a gap.
    #[serde(skip)]
    pub end_offset: u64,
}

/// Read up to the last `max_bytes` of `path` and synthesize the most recent live game state
/// without replaying historical [`ClientLogEvent::PlayerSlain`] events.
pub fn read_recent_state(path: &Path, max_bytes: u64) -> Result<ClientLogRecentState> {
    let mut file = File::open(path)
        .with_context(|| format!("failed to open Client.txt at {}", path.display()))?;
    let file_len = file
        .metadata()
        .with_context(|| format!("failed to stat {}", path.display()))?
        .len();
    let start = file_len.saturating_sub(max_bytes);
    if start > 0 {
        file.seek(SeekFrom::Start(start))
            .with_context(|| format!("failed to seek {}", path.display()))?;
    }

    let mut buf = Vec::new();
    file.read_to_end(&mut buf)
        .with_context(|| format!("failed to read tail of {}", path.display()))?;
    let complete_len = buf.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    let text = String::from_utf8_lossy(&buf[..complete_len]);
    let body = if start > 0 {
        text.find('\n').map_or("", |idx| &text[idx + 1..])
    } else {
        text.as_ref()
    };

    let mut state = ClientLogRecentState {
        end_offset: start + complete_len as u64,
        ..Default::default()
    };
    for event in body.lines().filter_map(parse_client_log_line) {
        if matches!(
            event,
            ClientLogEvent::LevelUp { .. }
                | ClientLogEvent::ZoneEntered { .. }
                | ClientLogEvent::PassiveAllocated { .. }
                | ClientLogEvent::AchievementStored { .. }
                | ClientLogEvent::OtherPlayerSeen { .. }
                | ClientLogEvent::Connected { .. }
                | ClientLogEvent::LogFileOpened
        ) {
            state.events.push(event.clone());
        }
        match event {
            ClientLogEvent::LevelUp {
                timestamp,
                character_name,
                class_name,
                level,
            } => {
                if let Some(existing) = state
                    .known_characters
                    .iter_mut()
                    .find(|(n, _)| n.eq_ignore_ascii_case(&character_name))
                {
                    existing.1 = class_name.clone();
                } else {
                    state
                        .known_characters
                        .push((character_name.clone(), class_name.clone()));
                }
                state.character_name = Some(character_name);
                state.class_name = Some(class_name);
                state.level = Some(level);
                state.last_event_timestamp = Some(timestamp);
            }
            ClientLogEvent::ZoneEntered {
                timestamp,
                area_id,
                area_level,
                inferred_milestone,
            } => {
                state.area_id = Some(area_id);
                state.area_name = None;
                state.area_level = Some(area_level);
                state.inferred_milestone = inferred_milestone;
                state.last_event_timestamp = Some(timestamp);
            }
            ClientLogEvent::SceneChanged {
                timestamp,
                area_name,
            } => {
                state.area_name = Some(area_name);
                state.last_event_timestamp = Some(timestamp);
            }
            ClientLogEvent::LoadingScreen {
                timestamp,
                area_name,
                ..
            } => {
                if is_valid_scene_name(&area_name) && state.area_name.is_none() {
                    state.area_name = Some(area_name);
                }
                state.last_event_timestamp = Some(timestamp);
            }
            ClientLogEvent::LogFileOpened => {
                state.character_name = None;
                state.class_name = None;
                state.level = None;
                state.area_id = None;
                state.area_name = None;
                state.area_level = None;
                state.inferred_milestone = None;
            }
            ClientLogEvent::Connected { timestamp, host } => {
                state.last_connected_host = Some(host);
                state.last_event_timestamp = Some(timestamp);
            }
            ClientLogEvent::PlayerSlain { .. }
            | ClientLogEvent::NpcDialogue { .. }
            | ClientLogEvent::OtherPlayerSeen { .. }
            | ClientLogEvent::PassiveAllocated { .. }
            | ClientLogEvent::AchievementStored { .. } => {}
        }
    }
    Ok(state)
}

/// Incremental, rotation-safe tailer for Path of Exile 2's `Client.txt`.
pub struct ClientLogTailer {
    path: PathBuf,
    offset: u64,
    pending_bytes: Vec<u8>,
    #[cfg(unix)]
    file_id: Option<(u64, u64)>,
}

impl ClientLogTailer {
    /// Open `Client.txt` and seek directly to EOF so only subsequent events are emitted.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self> {
        Self::open_at(path, None)
    }

    fn open_at(path: impl Into<PathBuf>, offset: Option<u64>) -> Result<Self> {
        let path = path.into();
        let meta = fs::metadata(&path)
            .with_context(|| format!("failed to stat Client.txt at {}", path.display()))?;
        Ok(Self {
            path,
            offset: offset.filter(|&o| o <= meta.len()).unwrap_or(meta.len()),
            pending_bytes: Vec::new(),
            #[cfg(unix)]
            file_id: Some((meta.dev(), meta.ino())),
        })
    }

    /// Reconstruct the latest state from the tail of `Client.txt` and open a tailer that
    /// continues exactly where that tail ended, so no line is skipped or read twice.
    pub fn open_with_recent_state(
        path: impl Into<PathBuf>,
    ) -> Result<(Self, ClientLogRecentState)> {
        let path = path.into();
        let recent = read_recent_state(&path, RECENT_STATE_TAIL_BYTES)?;
        Ok((Self::open_at(path, Some(recent.end_offset))?, recent))
    }

    fn reset_cursor(&mut self) {
        self.offset = 0;
        self.pending_bytes.clear();
    }

    /// Read any newly appended complete log lines since the previous poll, recovering cleanly
    /// if `Client.txt` was truncated or rotated in place.
    pub fn poll_events(&mut self) -> Result<Vec<ClientLogEvent>> {
        let stat_meta = match fs::metadata(&self.path) {
            Ok(m) => m,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => {
                return Err(err).with_context(|| {
                    format!("failed to stat Client.txt at {}", self.path.display())
                });
            }
        };

        #[cfg(unix)]
        let stat_same_file = self.file_id == Some((stat_meta.dev(), stat_meta.ino()));
        #[cfg(not(unix))]
        let stat_same_file = true;
        if stat_same_file && stat_meta.len() == self.offset {
            return Ok(Vec::new());
        }

        let mut file = match File::open(&self.path) {
            Ok(f) => f,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => {
                return Err(err).with_context(|| {
                    format!("failed to open Client.txt at {}", self.path.display())
                });
            }
        };

        let meta = file
            .metadata()
            .with_context(|| format!("failed to stat {}", self.path.display()))?;
        let file_len = meta.len();
        #[cfg(unix)]
        let rotated = {
            let new_id = Some((meta.dev(), meta.ino()));
            let changed = self.file_id.is_some() && self.file_id != new_id;
            self.file_id = new_id;
            changed
        };
        #[cfg(not(unix))]
        let rotated = false;

        if file_len < self.offset || rotated {
            self.reset_cursor();
        }
        if file_len == self.offset {
            return Ok(Vec::new());
        }

        file.seek(SeekFrom::Start(self.offset))
            .with_context(|| format!("failed to seek {}", self.path.display()))?;
        let prev_len = self.pending_bytes.len();
        file.read_to_end(&mut self.pending_bytes)
            .with_context(|| format!("failed to read {}", self.path.display()))?;
        self.offset += (self.pending_bytes.len() - prev_len) as u64;

        let mut events = Vec::new();
        let mut start = 0usize;
        while let Some(rel_nl) = self.pending_bytes[start..].iter().position(|&b| b == b'\n') {
            let end = start + rel_nl;
            let line = String::from_utf8_lossy(&self.pending_bytes[start..end]);
            if let Some(event) = parse_client_log_line(&line) {
                events.push(event);
            }
            start = end + 1;
        }
        if start > 0 {
            self.pending_bytes.drain(..start);
        }
        Ok(events)
    }
}

/// Attributes `Client.txt` events that name no character (zone entries, passive allocations) to
/// the player's own character in the current game session.
///
/// The session character is the last character a level-up line confirmed as one of the user's
/// own (see [`ClientLogSession::claim`]). Events seen before that in a session are held and handed
/// over when the first own level-up arrives. A new `LOG FILE OPENING` session forgets everything,
/// connecting to the login server (character select) forgets the character and held events, and
/// names seen joining or leaving the area are remembered as other players.
#[derive(Debug, Clone, Default)]
pub struct ClientLogSession {
    character: Option<String>,
    other_players: HashSet<String>,
    pending: Vec<ClientLogEvent>,
}

impl ClientLogSession {
    /// Feed one event. Returns the session character for a zone entry or passive allocation
    /// when known; otherwise holds those events until [`ClientLogSession::claim`].
    pub fn observe(&mut self, event: &ClientLogEvent) -> Option<String> {
        match event {
            ClientLogEvent::LogFileOpened => {
                *self = Self::default();
                None
            }
            ClientLogEvent::Connected { host, .. } if host.contains(".login.") => {
                self.character = None;
                self.pending.clear();
                None
            }
            ClientLogEvent::OtherPlayerSeen { character_name, .. } => {
                self.other_players
                    .insert(character_name.trim().to_ascii_lowercase());
                None
            }
            ClientLogEvent::ZoneEntered { .. }
            | ClientLogEvent::PassiveAllocated { .. }
            | ClientLogEvent::AchievementStored { .. } => {
                if self.character.is_none() {
                    self.pending.push(event.clone());
                }
                self.character.clone()
            }
            _ => None,
        }
    }

    /// Whether `name` is not the user: it joined or left the area this session, or the session
    /// already belongs to another character.
    pub fn is_other_player(&self, name: &str) -> bool {
        let name = name.trim();
        self.other_players.contains(&name.to_ascii_lowercase())
            || self
                .character
                .as_deref()
                .is_some_and(|own| !own.eq_ignore_ascii_case(name))
    }

    /// Mark `name` as the user's character for this session, returning held events now owned by it.
    pub fn claim(&mut self, name: &str) -> Vec<ClientLogEvent> {
        self.character = Some(name.to_string());
        std::mem::take(&mut self.pending)
    }
}
