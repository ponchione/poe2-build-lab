pub mod client_log;
mod client_log_discover;
pub mod clipboard;
pub mod clipboard_filter;
mod death_eval;
pub mod death_log;
mod death_summary;
mod death_update;
pub mod item_eval;
pub mod item_session;
mod item_text;
#[cfg(test)]
mod session_tests;
mod verdict;
pub mod watch;

pub use client_log::{
    CLIENT_TXT_ENV, ClientLogEvent, ClientLogRecentState, ClientLogTailer, DEFAULT_STEAM_VDF_PATH,
    RECENT_STATE_TAIL_BYTES, discover_client_txt, discover_client_txt_with,
    infer_milestone_from_area, parse_client_log_line, parse_steam_library_folders_vdf,
    read_recent_state,
};
pub use clipboard::{
    ClipboardFrame, ClipboardPollEvent, ClipboardPoller, CompanionClipboardConfig,
    CompanionClipboardEvent, build_watcher_script, decode_clipboard_frame,
    read_windows_clipboard_raw, run_companion_clipboard_loop,
};
pub use clipboard_filter::{
    ALLOWED_CLIPBOARD_PROCESSES, ClipboardPayload, MAX_ITEM_CLIPBOARD_BYTES, MAX_SHARE_CODE_BYTES,
    MIN_SHARE_CODE_BYTES, ShareCodePreview, VALID_POE2_RARITIES, classify_clipboard_payload,
    is_allowed_clipboard_process, is_pob2_process, is_poe2_item_clipboard,
    parse_share_code_preview_xml,
};
pub use death_log::{
    DEATH_LOG_SCHEMA_VERSION, DeathDamageKind, DeathDamageType, DeathHistorySummary, DeathLogEntry,
    DeathLogOptions, DeathLogReport, DeathLogResources, FloorRelevance, ImplicatedFloor,
    PreparedDeathLog, UpdateDeathEntryPatch, append_death_entry, default_death_log_path,
    finish_death_log, map_death_to_pass4_floors, parse_area_mods, prepare_death_log,
    prepare_death_log_with_resources, read_death_entries, record_auto_death_with_resources,
    record_death, record_death_with_resources, record_death_with_supervisor,
    summarize_death_history, summarize_death_history_from_path, update_death_entry_with_resources,
    validate_slug, write_death_entries_atomic,
};
pub use item_eval::{
    AttributeDeltas, DpsDeltas, ItemEvalOptions, ItemEvalReport, ItemInputSource, MaxHitDeltas,
    MetricDelta, ResistDeltas, SlotItemComparison, SlotResolutionKind, SpiritDeltas,
    WeaponSetItemDelta, evaluate_item, evaluate_item_with_session, evaluate_item_with_supervisor,
    normalize_raw_item_text, normalize_slot_name, read_item_from_clipboard, read_item_from_file,
    read_item_from_stdin,
};
pub use item_session::{ITEM_EVAL_OUTPUT_KEYS, ItemEvalSession};
pub use item_text::flag_level_requirement;
pub use verdict::{LootEvalVerdict, classify_item_eval_verdict};
pub use watch::{
    LootEvalRecord, WatchDirReport, WatchOptions, append_loot_eval, append_loot_eval_to_path,
    build_loot_eval_record, default_loot_evals_path, load_loot_evals, read_loot_evals_from_path,
    run_watch_dir, run_watch_loop, run_watch_once,
};
