use crate::buildspec::CANONICAL_MILESTONES;

use super::client_log::ClientLogEvent;

const LOG_FILE_OPENING_MARKER: &str = "***** LOG FILE OPENING *****";

/// Infer a `profiles/milestones.toml` milestone slug from a PoE 2 `area_id` and `area_level`.
pub fn infer_milestone_from_area(area_id: &str, area_level: u8) -> Option<&'static str> {
    let lower = area_id.trim().to_ascii_lowercase();
    if lower.is_empty()
        || lower.contains("hideout")
        || lower.starts_with("worldmap")
        || lower.ends_with("_worldmap")
        || lower == "login"
        || lower == "characterselect"
    {
        return None;
    }
    if let Some(act) = campaign_act_prefix(&lower) {
        return campaign_act_milestone(act);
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

/// The campaign act (1 to 6) in the `g<act>_` prefix of a lowercase area id.
pub(super) fn campaign_act_prefix(lower_area_id: &str) -> Option<u8> {
    match lower_area_id.as_bytes() {
        [b'g', act @ b'1'..=b'6', b'_', ..] => Some(act - b'0'),
        _ => None,
    }
}

pub(super) fn campaign_act_milestone(act: u8) -> Option<&'static str> {
    (1..=6)
        .contains(&act)
        .then(|| CANONICAL_MILESTONES[usize::from(act) - 1])
}

/// Parse a single PoE 2 v1.0 `Client.txt` line into a structured [`ClientLogEvent`], if recognized.
///
/// Game messages follow the `[... Client N]` prefix as `: <message>`. Speech is unprefixed
/// `Speaker: text`, which NPCs and other players' local chat share, so [`ClientLogEvent::NpcDialogue`]
/// consumers must match speakers against known NPCs.
pub fn parse_client_log_line(line: &str) -> Option<ClientLogEvent> {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    let trimmed = trimmed.strip_prefix('\u{feff}').unwrap_or(trimmed);
    let trimmed_ws = trimmed.trim();
    let after_timestamp = trimmed_ws
        .get(..19)
        .filter(|ts| is_client_log_timestamp(ts.as_bytes()))
        .and_then(|_| trimmed_ws.get(19..))
        .map(str::trim);
    if trimmed_ws == LOG_FILE_OPENING_MARKER || after_timestamp == Some(LOG_FILE_OPENING_MARKER) {
        return Some(ClientLogEvent::LogFileOpened);
    }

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

    if let Some(load_rest) = rest.strip_prefix("[LOADING SCREEN] (") {
        return parse_loading_screen(timestamp, load_rest);
    }

    if let Some(alloc_rest) = rest.strip_prefix("Successfully allocated passive skill id: ") {
        let (string_id, name) = alloc_rest.split_once(", name: ")?;
        let string_id = string_id.trim();
        return (!string_id.is_empty() && !string_id.chars().any(char::is_whitespace)).then(|| {
            ClientLogEvent::PassiveAllocated {
                timestamp: timestamp.to_string(),
                string_id: string_id.to_string(),
                name: name.trim().to_string(),
            }
        });
    }

    if let Some(ach_rest) = rest.strip_prefix("Achivement stored: ") {
        let achievement_id = ach_rest.trim();
        let valid = !achievement_id.is_empty()
            && achievement_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_');
        return valid.then(|| ClientLogEvent::AchievementStored {
            timestamp: timestamp.to_string(),
            achievement_id: achievement_id.to_string(),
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

    let Some(chat_body) = rest.strip_prefix(": ") else {
        return parse_npc_dialogue(timestamp, rest);
    };
    if let Some(character_name) = chat_body
        .strip_suffix(" has joined the area.")
        .or_else(|| chat_body.strip_suffix(" has left the area."))
        .map(str::trim)
    {
        return is_valid_character_token(character_name).then(|| ClientLogEvent::OtherPlayerSeen {
            timestamp: timestamp.to_string(),
            character_name: character_name.to_string(),
        });
    }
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

    if let Some(character_name) = chat_body
        .strip_suffix(" has been slain.")
        .or_else(|| chat_body.strip_suffix(" has committed suicide."))
        .map(str::trim)
    {
        return is_valid_character_token(character_name).then(|| ClientLogEvent::PlayerSlain {
            timestamp: timestamp.to_string(),
            character_name: character_name.to_string(),
        });
    }
    None
}

fn parse_loading_screen(timestamp: &str, after_open_paren: &str) -> Option<ClientLogEvent> {
    let (area_raw, after_close) = after_open_paren.split_once(") Duration = ")?;
    let area_name = area_raw.trim();
    if area_name.is_empty() {
        return None;
    }
    let dur_str = after_close
        .trim()
        .strip_suffix(" seconds")
        .or_else(|| after_close.trim().strip_suffix(" second"))?
        .trim();
    let secs = dur_str.parse::<f64>().ok()?;
    if !secs.is_finite() || secs < 0.0 {
        return None;
    }
    let duration_ms = (secs * 1000.0).round() as u64;
    Some(ClientLogEvent::LoadingScreen {
        timestamp: timestamp.to_string(),
        area_name: area_name.to_string(),
        duration_ms,
    })
}

fn parse_npc_dialogue(timestamp: &str, line_body: &str) -> Option<ClientLogEvent> {
    let (speaker_raw, text_raw) = line_body.split_once(": ")?;
    let speaker = speaker_raw.trim();
    let text = text_raw.trim();
    if speaker.is_empty() || text.is_empty() || speaker.len() > 64 {
        return None;
    }
    let first = speaker.as_bytes()[0];
    if matches!(first, b'#' | b'$' | b'%' | b'&' | b'@' | b'<' | b'[') {
        return None;
    }
    if speaker.contains('<')
        || speaker.contains('>')
        || speaker.contains('[')
        || speaker.contains(']')
        || speaker.bytes().any(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some(ClientLogEvent::NpcDialogue {
        timestamp: timestamp.to_string(),
        speaker: speaker.to_string(),
        text: text.to_string(),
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

pub(super) fn is_valid_scene_name(name: &str) -> bool {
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
