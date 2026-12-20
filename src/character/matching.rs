use crate::buildspec::{ASCENDANCIES_1_0, lookup_ascendancy, lookup_ascendancy_by_name};

use super::store::CharacterProfile;
use super::summary::CharacterSummary;

/// Match a live `Client.txt` game event to a non-archived character profile.
///
/// Matches by explicit `in_game_name` (case-insensitive) first across all non-archived characters;
/// otherwise falls back to the active non-archived character only when its `in_game_name` is unset
/// and `class_name` matches its PoE 2 class (and ascendancy if configured).
pub fn match_character_for_game_event<'a>(
    chars: &'a [CharacterSummary],
    character_name: &str,
    class_name: Option<&str>,
) -> Option<&'a CharacterSummary> {
    let ign = character_name.trim();
    if ign.is_empty() {
        return None;
    }

    if let Some(matched) = chars.iter().find(|c| {
        !c.archived
            && c.in_game_name
                .as_deref()
                .map(str::trim)
                .is_some_and(|bound| !bound.is_empty() && bound.eq_ignore_ascii_case(ign))
    }) {
        return Some(matched);
    }

    let event_class = class_name.map(str::trim).filter(|s| !s.is_empty())?;
    chars.iter().find(|c| {
        !c.archived
            && c.active
            && c.in_game_name
                .as_deref()
                .is_none_or(|bound| bound.trim().is_empty())
            && class_matches_character(&c.class, c.ascendancy.as_deref(), event_class)
    })
}

/// Match a live `Client.txt` game event against lightweight [`CharacterProfile`] records
/// without scanning per-character JSONL logs.
pub fn match_profile_for_game_event<'a>(
    active_slug: Option<&str>,
    profiles: &'a [CharacterProfile],
    character_name: &str,
    class_name: Option<&str>,
) -> Option<&'a CharacterProfile> {
    let ign = character_name.trim();
    if ign.is_empty() {
        return None;
    }
    if let Some(matched) = profiles.iter().find(|c| {
        !c.archived
            && c.in_game_name
                .as_deref()
                .map(str::trim)
                .is_some_and(|bound| !bound.is_empty() && bound.eq_ignore_ascii_case(ign))
    }) {
        return Some(matched);
    }
    let event_class = class_name.map(str::trim).filter(|s| !s.is_empty())?;
    profiles.iter().find(|c| {
        !c.archived
            && active_slug == Some(c.slug.as_str())
            && c.in_game_name
                .as_deref()
                .is_none_or(|bound| bound.trim().is_empty())
            && class_matches_character(&c.class, c.ascendancy.as_deref(), event_class)
    })
}

/// The active, non-archived profile while no in-game name is bound to it: the fallback owner of
/// a `Client.txt` death seen before any level-up has revealed the character's class.
pub fn unbound_active_profile<'a>(
    active_slug: Option<&str>,
    profiles: &'a [CharacterProfile],
) -> Option<&'a CharacterProfile> {
    profiles.iter().find(|c| {
        !c.archived
            && active_slug == Some(c.slug.as_str())
            && c.in_game_name
                .as_deref()
                .is_none_or(|bound| bound.trim().is_empty())
    })
}

fn class_matches_character(
    char_class: &str,
    char_ascendancy: Option<&str>,
    event_class_raw: &str,
) -> bool {
    if char_class.eq_ignore_ascii_case(event_class_raw) {
        return true;
    }

    let asc = lookup_ascendancy(event_class_raw)
        .or_else(|| {
            ASCENDANCIES_1_0
                .iter()
                .find(|a| a.internal_id.eq_ignore_ascii_case(event_class_raw))
        })
        .or_else(|| lookup_ascendancy_by_name(event_class_raw));
    let Some(asc_info) = asc else {
        return false;
    };
    if !char_class.eq_ignore_ascii_case(asc_info.class_name) {
        return false;
    }
    match char_ascendancy.map(str::trim).filter(|s| !s.is_empty()) {
        None => true,
        Some(existing) => {
            existing.eq_ignore_ascii_case(asc_info.internal_id)
                || existing.eq_ignore_ascii_case(asc_info.display_name)
        }
    }
}
