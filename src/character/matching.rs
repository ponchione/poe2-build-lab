use super::profile::CharacterProfile;
use super::validate::{lookup_ascendancy_any, non_empty_trimmed};

/// Match a live `Client.txt` game event to a non-archived character profile.
///
/// Matches by explicit `in_game_name` (case-insensitive) first across all non-archived characters;
/// otherwise falls back to the active non-archived character only when its `in_game_name` is unset
/// and `class_name` matches its PoE 2 class (and ascendancy if configured).
pub fn match_profile_for_game_event<'a>(
    active_slug: Option<&str>,
    profiles: &'a [CharacterProfile],
    character_name: &str,
    class_name: Option<&str>,
) -> Option<&'a CharacterProfile> {
    let ign = non_empty_trimmed(Some(character_name))?;
    let bound = profiles.iter().find(|c| {
        !c.archived
            && non_empty_trimmed(c.in_game_name.as_deref())
                .is_some_and(|bound| bound.eq_ignore_ascii_case(ign))
    });
    if bound.is_some() {
        return bound;
    }
    let event_class = non_empty_trimmed(class_name)?;
    unbound_active_profile(active_slug, profiles)
        .filter(|c| class_matches_character(&c.class, c.ascendancy.as_deref(), event_class))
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
    char_class.eq_ignore_ascii_case(asc_info.class_name)
        && non_empty_trimmed(char_ascendancy).is_none_or(|existing| {
            existing.eq_ignore_ascii_case(asc_info.internal_id)
                || existing.eq_ignore_ascii_case(asc_info.display_name)
        })
}
