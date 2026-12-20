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
mod hud_script_audio;
mod hud_types;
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
mod waystone_rules_extra;
pub mod world_areas;

pub use client_log::{
    CLIENT_TXT_ENV, ClientLogEvent, ClientLogRecentState, ClientLogSession, ClientLogTailer,
    DEFAULT_STEAM_VDF_PATH, RECENT_STATE_TAIL_BYTES, discover_client_txt, discover_client_txt_with,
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
    is_allowed_clipboard_process, is_pob2_process, parse_share_code_preview_xml,
};
pub use clipboard_insight::{
    ClipboardInsight, ClipboardInsightPayload, InsightSeverity, PrecursorTabletReport,
    build_gem_insight, build_socketable_insight, build_tablet_insight, build_uncut_gem_insight,
    build_waystone_insight, parse_precursor_tablet,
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
pub use display_config::{
    POE2_CONFIG_INI_ENV, Poe2DisplayConfigCheck, Poe2DisplayMode, discover_poe2_display_config,
    discover_poe2_display_config_from_roots, parse_poe2_display_config_ini,
    read_poe2_display_config_file,
};
pub use gem_clipboard::{
    DbGemRecord, GemAdviceStatus, GemClipboardReport, GemGroupMatch, GemKind, ParsedCutGem,
    ParsedUncutGem, SupportProbeResult, UncutGemClipboardReport, UncutGemRecommendation,
    evaluate_cut_gem_clipboard, evaluate_uncut_gem_clipboard, lookup_gem_in_db, parse_cut_gem_text,
    parse_uncut_gem_text,
};
pub use hud_overlay::{
    DEFAULT_HUD_DURATION_MS, DEFAULT_HUD_OPACITY, HudChime, HudCorner, HudDispatchOptions,
    HudOverlayBridge, HudToastKind, HudToastMessage, HudTone, HudWireCommand,
    build_hud_overlay_csharp, build_hud_overlay_script, default_hud_test_toast,
    encode_hud_script_utf16le, encode_wire_json_line, is_powershell_available,
};
pub use item_eval::{
    AttributeDeltas, DpsDeltas, ItemEvalOptions, ItemEvalReport, ItemInputSource, MaxHitDeltas,
    MetricDelta, ResistDeltas, SlotItemComparison, SlotResolutionKind, SpiritDeltas,
    WeaponSetItemDelta, evaluate_item, evaluate_item_with_session, evaluate_item_with_supervisor,
    normalize_raw_item_text, normalize_slot_name, read_item_from_clipboard, read_item_from_file,
    read_item_from_stdin,
};
pub use item_session::{ITEM_EVAL_OUTPUT_KEYS, ItemEvalSession};
pub use item_text::{display_name_from_header, flag_level_requirement};
pub use quest_tracker::{
    QuestRewardCatalog, QuestRewardEntry, QuestRewardStatus, QuestTrackerView, QuestZoneAlert,
};
pub use rune_eval::{
    DbRuneRecord, ParsedSocketable, RuneEvalReport, RuneSlotMod, RuneSlotSimulation,
    apply_rune_to_item_raw, evaluate_socketable_with_session, lookup_rune_in_db,
    parse_socketable_text,
};
pub use screenshot_watch::{
    CapturedDeathScreenshot, DEATH_SCREENSHOT_WINDOW_SECS, DEATH_SCREENSHOTS_SUBDIR,
    DeathScreenshotWatcher, MAX_DEATH_SCREENSHOT_BYTES, SCREENSHOTS_DIR_ENV,
    capture_screenshot_file_for_death, death_screenshots_dir, discover_screenshots_dir,
    discover_screenshots_dir_with, is_poe2_screenshot_filename, resolve_safe_death_screenshot_path,
    validate_death_id_filename, validate_png_bytes,
};
pub use verdict::{LootEvalVerdict, classify_item_eval_verdict};
pub use watch::{
    LootEvalRecord, WatchDirReport, WatchOptions, append_loot_eval, append_loot_eval_to_path,
    build_loot_eval_record, default_loot_evals_path, load_loot_evals, read_loot_evals_from_path,
    run_watch_dir, run_watch_loop, run_watch_once,
};
pub use waystone_eval::{
    CharacterDefenseSnapshot, ModMapEntry, ParsedWaystoneMod, WAYSTONE_DEFENSE_OUTPUT_KEYS,
    WaystoneEvalReport, WaystoneFlaggedMod, WaystoneSeverity, evaluate_waystone_against_defenses,
    evaluate_waystone_with_supervisor, normalize_waystone_mod_line,
};
pub use waystone_modmap::ModMapCatalog;
pub use waystone_parse::{ParsedWaystone, parse_waystone_text};
pub use world_areas::{
    ResolvedZone, WorldAreaCatalog, WorldAreaInfo, ZoneCategory, normalize_area_name,
};
