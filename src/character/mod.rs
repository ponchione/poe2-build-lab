pub(crate) mod jsonl;
pub mod live;
pub mod matching;
pub mod snapshot;
mod snapshot_diff;
pub mod store;
mod validate;

pub use live::{LIVE_SPEC, live_spec_path, resolve_live_spec_target};
pub use matching::{
    match_character_for_game_event, match_profile_for_game_event, unbound_active_profile,
};
pub use snapshot::{
    DiffGemChange, DiffGemEntry, DiffMovedPassiveNode, DiffPassiveNode, GemDiffSummary,
    ItemSlotDiff, PassiveTreeDiff, SNAPSHOT_SCHEMA_VERSION, SaveSnapshotOptions,
    SaveSnapshotReport, SlotDiffKind, SnapshotDiffOptions, SnapshotDiffReport, SnapshotEntry,
    SnapshotListReport, diff_passive_trees, diff_snapshots, diff_snapshots_with_supervisor,
    list_snapshots, save_snapshot, save_snapshot_with_supervisor,
};
pub use store::{
    ACTIVE_CHARACTER_ENV, CHARACTER_SCHEMA_VERSION, CharacterListReport, CharacterProfile,
    CharacterShowReport, CharacterSummary, CharacterUseReport, CreateCharacterOptions,
    DEFAULT_ACTIVE_SPEC, DEFAULT_GUARDRAIL_PROFILE, ResolvedSpecTarget, TargetResolutionSource,
    UpdateCharacterOptions, active_character_file, archive_character, character_dir,
    character_toml_path, create_character, current_utc_iso8601, get_active_character,
    list_character_profiles, list_characters, list_characters_report, load_character,
    resolve_ascendancy_for_class, resolve_character_slug, resolve_playable_class,
    resolve_spec_target, save_character, set_active_character, show_character, update_character,
    validate_active_spec_relpath, validate_slug,
};
