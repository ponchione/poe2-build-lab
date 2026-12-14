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

/// Infer a `profiles/milestones.toml` milestone slug from a PoE 2 `area_id` and `area_level`.
pub fn infer_milestone_from_area(area_id: &str, area_level: u8) -> Option<&'static str> {
    let lower = area_id.trim().to_ascii_lowercase();
    if lower.is_empty()
        || lower.contains("hideout")
        || lower.starts_with("worldmap")
        || lower == "login"
        || lower == "characterselect"
    {
        return None;
    }
    if lower.starts_with("g1_") {
        return Some("act1");
    }
    if lower.starts_with("g2_") {
        return Some("act2");
    }
    if lower.starts_with("g3_") {
        return Some("act3");
    }
    if lower.starts_with("g4_") {
        return Some("act4");
    }
    if lower.starts_with("g5_") {
        return Some("act5");
    }
    if lower.starts_with("g6_") {
        return Some("act6");
    }
    if lower.starts_with("map") || lower.starts_with("endgame") || lower.starts_with("atlas") {
        return Some(if area_level >= 75 {
            "endgame"
        } else {
            "early-maps"
        });
    }
    match area_level {
        75..=100 => Some("endgame"),
        65..=74 => Some("early-maps"),
        61..=64 => Some("act6"),
        54..=60 => Some("act5"),
        46..=53 => Some("act4"),
        33..=45 => Some("act3"),
        17..=32 => Some("act2"),
        1..=16 => Some("act1"),
        _ => None,
    }
}

/// Parse a single PoE 2 v1.0 `Client.txt` line into a structured [`ClientLogEvent`], if recognized.
pub fn parse_client_log_line(line: &str) -> Option<ClientLogEvent> {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    let trimmed = trimmed.strip_prefix('\u{feff}').unwrap_or(trimmed);
    let (timestamp, rest) = split_client_log_prefix(trimmed)?;

    if let Some(gen_rest) = rest.strip_prefix("Generating level ") {
        let (lvl_str, after_area) = gen_rest.split_once(" area \"")?;
        let area_level = lvl_str.trim().parse::<u8>().ok()?;
        let area_id = after_area[..after_area.find('"')?].trim();
        return (!area_id.is_empty()).then(|| ClientLogEvent::ZoneEntered {
            timestamp: timestamp.to_string(),
            area_id: area_id.to_string(),
            area_level,
            inferred_milestone: infer_milestone_from_area(area_id, area_level).map(str::to_string),
        });
    }

    if let Some(scene_rest) = rest.strip_prefix("[SCENE] Set Source [")
        && let Some(area_name) = scene_rest.strip_suffix(']').map(str::trim)
    {
        return is_valid_scene_name(area_name).then(|| ClientLogEvent::SceneChanged {
            timestamp: timestamp.to_string(),
            area_name: area_name.to_string(),
        });
    }

    if let Some(conn_rest) = rest.strip_prefix("Connected to ") {
        let (host, timing) = conn_rest.split_once(" in ")?;
        let (host, timing) = (host.trim(), timing.trim());
        let valid = !host.is_empty()
            && !host.chars().any(char::is_whitespace)
            && (timing.ends_with("ms.") || timing.ends_with("ms"));
        return valid.then(|| ClientLogEvent::Connected {
            timestamp: timestamp.to_string(),
            host: host.to_string(),
        });
    }

    let chat_body = rest.strip_prefix(": ")?;
    if let Some((who, lvl_raw)) = chat_body.rsplit_once(" is now level ") {
        let level = lvl_raw.trim().trim_end_matches('.').parse::<u8>().ok()?;
        let (name_raw, class_raw) = who.trim().strip_suffix(')')?.rsplit_once(" (")?;
        let (character_name, class_name) = (name_raw.trim(), class_raw.trim());
        let valid = (1..=100).contains(&level)
            && is_valid_character_token(character_name)
            && !class_name.is_empty();
        return valid.then(|| ClientLogEvent::LevelUp {
            timestamp: timestamp.to_string(),
            character_name: character_name.to_string(),
            class_name: class_name.to_string(),
            level,
        });
    }

    let character_name = chat_body
        .strip_suffix(" has been slain.")
        .or_else(|| chat_body.strip_suffix(" has committed suicide."))?
        .trim();
    is_valid_character_token(character_name).then(|| ClientLogEvent::PlayerSlain {
        timestamp: timestamp.to_string(),
        character_name: character_name.to_string(),
    })
}

fn split_client_log_prefix(line: &str) -> Option<(&str, &str)> {
    let bytes = line.as_bytes();
    if bytes.len() < 21 || !is_client_log_timestamp(&bytes[..19]) || bytes[19] != b' ' {
        return None;
    }
    let after_ts = &line[20..];
    let after_open = &after_ts[after_ts.find('[')? + 1..];
    let close = after_open.find(']')?;
    after_open[..close]
        .contains(" Client ")
        .then(|| (&line[..19], after_open[close + 1..].trim_start()))
}

fn is_client_log_timestamp(b: &[u8]) -> bool {
    const DELIMS: [(usize, u8); 5] = [(4, b'/'), (7, b'/'), (10, b' '), (13, b':'), (16, b':')];
    b.len() == 19
        && DELIMS.iter().all(|&(i, ch)| b[i] == ch)
        && b.iter()
            .enumerate()
            .all(|(i, byte)| DELIMS.iter().any(|&(d, _)| d == i) || byte.is_ascii_digit())
}

fn is_valid_character_token(name: &str) -> bool {
    !name.is_empty() && !name.contains(':') && !name.chars().any(char::is_whitespace)
}

fn is_valid_scene_name(name: &str) -> bool {
    if name.is_empty() || (name.starts_with('(') && name.ends_with(')')) {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    if lower == "world map" || lower == "atlas" {
        return false;
    }
    let act_tail = lower
        .strip_prefix("cruel act ")
        .or_else(|| lower.strip_prefix("act "));
    !act_tail.is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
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
            ClientLogEvent::Connected { timestamp, host } => {
                state.last_connected_host = Some(host);
                state.last_event_timestamp = Some(timestamp);
            }
            ClientLogEvent::PlayerSlain { .. } => {}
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
