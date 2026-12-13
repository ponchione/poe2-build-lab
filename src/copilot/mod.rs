mod death_eval;
pub mod death_log;
pub mod item_eval;
pub mod item_session;
#[cfg(test)]
mod session_tests;
pub mod watch;

pub use death_log::{
    DEATH_LOG_SCHEMA_VERSION, DeathDamageKind, DeathDamageType, DeathHistorySummary, DeathLogEntry,
    DeathLogOptions, DeathLogReport, DeathLogResources, FloorRelevance, ImplicatedFloor,
    PreparedDeathLog, append_death_entry, default_death_log_path, finish_death_log,
    format_unix_secs_utc, map_death_to_pass4_floors, parse_area_mods, prepare_death_log,
    prepare_death_log_with_resources, read_death_entries, record_death,
    record_death_with_resources, record_death_with_supervisor, summarize_death_history,
    summarize_death_history_from_path, validate_slug,
};
pub use item_eval::{
    AttributeDeltas, DpsDeltas, ItemEvalOptions, ItemEvalReport, ItemInputSource, MaxHitDeltas,
    MetricDelta, ResistDeltas, SlotItemComparison, SlotResolutionKind, SpiritDeltas,
    WeaponSetItemDelta, evaluate_item, evaluate_item_with_session, evaluate_item_with_supervisor,
    normalize_raw_item_text, normalize_slot_name, read_item_from_clipboard, read_item_from_file,
    read_item_from_stdin,
};
pub use item_session::{ITEM_EVAL_OUTPUT_KEYS, ItemEvalSession};
pub use watch::{
    LootEvalRecord, LootEvalVerdict, WatchDirReport, WatchOptions, append_loot_eval,
    append_loot_eval_to_path, build_loot_eval_record, classify_item_eval_verdict,
    default_loot_evals_path, is_poe2_item_clipboard, load_loot_evals, read_loot_evals_from_path,
    read_windows_clipboard_raw, run_watch_dir, run_watch_loop, run_watch_once,
};
