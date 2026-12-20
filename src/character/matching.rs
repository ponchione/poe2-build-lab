use super::profile::CharacterProfile;
use super::summary::CharacterSummary;
use super::validate::{lookup_ascendancy_any, non_empty_trimmed};

struct MatchFields<'a> {
    archived: bool,
    active: bool,
    in_game_name: Option<&'a str>,
    class: &'a str,
    ascendancy: Option<&'a str>,
}

fn match_for_game_event<'a, T>(
    items: &'a [T],
    character_name: &str,
    class_name: Option<&str>,
    fields: impl Fn(&T) -> MatchFields<'_>,
) -> Option<&'a T> {
    let ign = non_empty_trimmed(Some(character_name))?;
    if let Some(matched) = items.iter().find(|item| {
        let f = fields(item);
        !f.archived
            && non_empty_trimmed(f.in_game_name)
                .is_some_and(|bound| bound.eq_ignore_ascii_case(ign))
    }) {
        return Some(matched);
    }
    let event_class = non_empty_trimmed(class_name)?;
    items.iter().find(|item| {
        let f = fields(item);
        !f.archived
            && f.active
            && non_empty_trimmed(f.in_game_name).is_none()
            && class_matches_character(f.class, f.ascendancy, event_class)
    })
}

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
    match_for_game_event(chars, character_name, class_name, |c| MatchFields {
        archived: c.archived,
        active: c.active,
        in_game_name: c.in_game_name.as_deref(),
        class: &c.class,
        ascendancy: c.ascendancy.as_deref(),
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
    match_for_game_event(profiles, character_name, class_name, |c| MatchFields {
        archived: c.archived,
        active: active_slug == Some(c.slug.as_str()),
        in_game_name: c.in_game_name.as_deref(),
        class: &c.class,
        ascendancy: c.ascendancy.as_deref(),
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
            && non_empty_trimmed(c.in_game_name.as_deref()).is_none()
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
    let Some(asc_info) = lookup_ascendancy_any(event_class_raw) else {
        return false;
    };
    if !char_class.eq_ignore_ascii_case(asc_info.class_name) {
        return false;
    }
    match non_empty_trimmed(char_ascendancy) {
        None => true,
        Some(existing) => {
            existing.eq_ignore_ascii_case(asc_info.internal_id)
                || existing.eq_ignore_ascii_case(asc_info.display_name)
        }
    }
}
