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

pub const RECENT_STATE_TAIL_BYTES: u64 = 64 * 1024;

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
    let text = String::from_utf8_lossy(&buf);
    let body = if start > 0 {
        text.find('\n').map_or("", |idx| &text[idx + 1..])
    } else {
        text.as_ref()
    };

    let mut state = ClientLogRecentState::default();
    for event in body.lines().filter_map(parse_client_log_line) {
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
                if inferred_milestone.is_some() {
                    state.inferred_milestone = inferred_milestone;
                }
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
                state.area_id = None;
                state.area_name = None;
                state.area_level = None;
            }
            ClientLogEvent::Connected { timestamp, host } => {
                state.last_connected_host = Some(host);
                state.last_event_timestamp = Some(timestamp);
            }
            ClientLogEvent::PlayerSlain { .. } | ClientLogEvent::NpcDialogue { .. } => {}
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
        let path = path.into();
        let meta = fs::metadata(&path)
            .with_context(|| format!("failed to stat Client.txt at {}", path.display()))?;
        Ok(Self {
            path,
            offset: meta.len(),
            pending_bytes: Vec::new(),
            #[cfg(unix)]
            file_id: Some((meta.dev(), meta.ino())),
        })
    }

    /// Open `Client.txt` at EOF and also reconstruct the latest state from the last 64 KB.
    pub fn open_with_recent_state(
        path: impl Into<PathBuf>,
    ) -> Result<(Self, ClientLogRecentState)> {
        let path = path.into();
        let recent = read_recent_state(&path, RECENT_STATE_TAIL_BYTES)?;
        Ok((Self::open(path)?, recent))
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
            Err(err) if err.kind() == ErrorKind::NotFound => {
                self.reset_cursor();
                #[cfg(unix)]
                {
                    self.file_id = None;
                }
                return Ok(Vec::new());
            }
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
            Err(err) if err.kind() == ErrorKind::NotFound => {
                self.reset_cursor();
                #[cfg(unix)]
                {
                    self.file_id = None;
                }
                return Ok(Vec::new());
            }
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
