pub(crate) mod jsonl;
pub mod live;
pub mod live_edit;
pub mod live_gear;
pub mod live_log_tree;
mod live_skill_steps;
pub mod live_skills;
pub mod live_uptime;
pub mod matching;
pub mod profile;
pub mod snapshot;
mod snapshot_diff;
pub mod store;
mod summary;
pub(crate) mod validate;

pub use live::{LIVE_SPEC, is_live_spec_path, live_spec_path, resolve_live_spec_target};
pub use live_edit::{
    LiveInitMode, build_fresh_live_spec, build_from_planned_live_spec,
    detect_ascendancy_internal_id, live_spec_file_path, load_live_spec,
    sync_live_spec_profile_fields, write_live_spec_atomic,
};
pub(crate) use live_gear::retain_tree_maps_for_allocated;
pub use live_gear::{
    LiveTreeToggleParams, apply_live_equip_mutation, apply_live_tree_toggle,
    apply_live_unequip_mutation, find_worn_item, parse_jewel_slot_node_id, resolve_equip_slot,
    stable_item_text,
};
pub use live_log_tree::{
    LoggedAllocation, LoggedAllocationOutcome, RejectReason, RejectedAllocation,
    allocated_generic_attribute_nodes, apply_logged_passive_allocations, attr_display_label,
    default_attr_short_for_class, node_attribute_choice, node_pool, normalize_confirmed_attributes,
    parse_attr_short,
};
pub use live_skills::{LiveSkillAction, apply_live_skill_action};
pub use live_uptime::apply_live_uptime_claim;
pub use matching::{
    match_character_for_game_event, match_profile_for_game_event, unbound_active_profile,
};
pub use profile::CharacterProfile;
pub(crate) use snapshot::load_snapshot_buildspec;
pub use snapshot::{
    DiffGemChange, DiffGemEntry, DiffMovedPassiveNode, DiffPassiveNode, GemDiffSummary,
    ItemSlotDiff, PassiveTreeDiff, SNAPSHOT_SCHEMA_VERSION, SaveSnapshotOptions,
    SaveSnapshotReport, SlotDiffKind, SnapshotDiffOptions, SnapshotDiffReport, SnapshotEntry,
    SnapshotListReport, diff_passive_trees, diff_snapshots, diff_snapshots_with_supervisor,
    list_snapshots, save_snapshot, save_snapshot_with_supervisor,
};
pub use store::{
    ACTIVE_CHARACTER_ENV, CHARACTER_SCHEMA_VERSION, CharacterShowReport, CharacterUseReport,
    CreateCharacterOptions, DEFAULT_ACTIVE_SPEC, DEFAULT_GUARDRAIL_PROFILE, ResolvedSpecTarget,
    TargetResolutionSource, UpdateCharacterOptions, active_character_file, archive_character,
    character_dir, character_toml_path, create_character, get_active_character,
    list_character_profiles, load_character, resolve_ascendancy_for_class, resolve_character_slug,
    resolve_playable_class, resolve_spec_target, save_character, set_active_character,
    show_character, update_character, validate_active_spec_relpath, validate_slug,
};
pub use summary::{CharacterListReport, CharacterSummary, list_characters, list_characters_report};
