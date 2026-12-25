pub mod client_log;
mod client_log_discover;
mod client_log_parse;
pub mod clipboard;
pub mod clipboard_filter;
pub mod clipboard_insight;
mod clipboard_share;
mod death_eval;
pub mod death_log;
mod death_summary;
mod death_update;
pub mod display_config;
pub mod gem_clipboard;
mod gem_clipboard_parse;
mod gem_db;
pub mod hud_overlay;
mod hud_script;
mod hud_types;
pub(crate) mod item_deltas;
pub mod item_eval;
pub mod item_session;
mod item_text;
pub mod quest_tracker;
mod rune_db;
pub mod rune_eval;
pub mod screenshot_watch;
#[cfg(test)]
mod session_tests;
mod uncut_gem_eval;
mod verdict;
pub mod watch;
pub mod waystone_eval;
mod waystone_modmap;
mod waystone_parse;
mod waystone_rules;
pub mod world_areas;

pub use client_log::{
    ClientLogEvent, ClientLogRecentState, ClientLogSession, ClientLogTailer, discover_client_txt,
    discover_client_txt_with, infer_milestone_from_area, parse_client_log_line,
    parse_steam_library_folders_vdf,
};
pub use clipboard::{
    ClipboardFrame, CompanionClipboardConfig, CompanionClipboardEvent, build_watcher_script,
    decode_clipboard_frame, read_windows_clipboard_raw, run_companion_clipboard_loop,
};
pub use clipboard_filter::{
    ClipboardPayload, ShareCodePreview, classify_clipboard_payload, is_allowed_clipboard_process,
};
pub use clipboard_insight::{
    ClipboardInsight, ClipboardInsightPayload, InsightSeverity, PrecursorTabletReport,
    build_gem_insight, build_socketable_insight, build_tablet_insight, build_uncut_gem_insight,
    build_waystone_insight, parse_precursor_tablet,
};
pub use death_log::{
    DEATH_LOG_SCHEMA_VERSION, DeathDamageKind, DeathDamageType, DeathLogEntry, DeathLogOptions,
    DeathLogReport, DeathLogResources, FloorRelevance, ImplicatedFloor, attach_death_screenshot,
    default_death_log_path, finish_death_log, map_death_to_pass4_floors, parse_area_mods,
    prepare_death_log_with_resources, read_death_entries, record_auto_death_with_resources,
    record_death, record_death_with_supervisor, summarize_death_history,
};
pub use display_config::{
    Poe2DisplayConfigCheck, discover_poe2_display_config, discover_poe2_display_config_from_roots,
};
pub use gem_clipboard::{
    GemAdviceStatus, GemKind, evaluate_cut_gem_clipboard, evaluate_uncut_gem_clipboard,
    lookup_gem_in_db, parse_cut_gem_text,
};
pub use hud_overlay::{
    DEFAULT_HUD_DURATION_MS, DEFAULT_HUD_OPACITY, HudChime, HudCorner, HudDispatchOptions,
    HudOverlayBridge, HudToastKind, HudToastMessage, HudTone, default_hud_test_toast,
};
pub use item_deltas::{
    AttributeDeltas, DpsDeltas, MaxHitDeltas, MetricDelta, ResistDeltas, SpiritDeltas,
};
pub use item_eval::{
    ItemEvalOptions, ItemEvalReport, ItemInputSource, SlotItemComparison, SlotResolutionKind,
    WeaponSetItemDelta, evaluate_item, evaluate_item_with_session, evaluate_item_with_supervisor,
    normalize_raw_item_text, read_item_from_clipboard, read_item_from_file, read_item_from_stdin,
};
pub use item_session::ItemEvalSession;
pub use item_text::{display_name_from_header, flag_level_requirement, is_unidentified};
pub use quest_tracker::{
    QuestRewardCatalog, QuestRewardEntry, QuestRewardStatus, QuestTrackerView, QuestZoneAlert,
};
pub use rune_eval::evaluate_socketable_with_session;
pub use screenshot_watch::{
    CapturedDeathScreenshot, DEATH_SCREENSHOT_WINDOW_SECS, DeathScreenshotWatcher,
    capture_screenshot_file_for_death, death_screenshots_dir, discover_screenshots_dir,
    validate_death_id_filename, validate_png_bytes,
};
pub use verdict::{LootEvalVerdict, classify_item_eval_verdict};
pub use watch::{
    LootEvalRecord, WatchDirReport, WatchOptions, append_loot_eval, build_loot_eval_record,
    default_loot_evals_path, load_loot_evals, run_watch_dir, run_watch_loop, run_watch_once,
};
pub use waystone_eval::{
    CharacterDefenseSnapshot, WaystoneEvalReport, WaystoneSeverity,
    evaluate_waystone_against_defenses, evaluate_waystone_with_supervisor,
    normalize_waystone_mod_line,
};
pub use world_areas::{WorldAreaCatalog, ZoneCategory};
