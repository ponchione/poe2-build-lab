pub mod api;
pub mod companion;
pub mod companion_clipboard;
pub mod companion_death;
pub mod companion_export;
pub mod companion_hud;
mod companion_hud_events;
mod companion_hud_format;
mod companion_hud_level;
mod companion_new_character;
mod companion_passives;
pub mod companion_progress;
pub mod companion_quests;
pub mod companion_routes;
pub mod companion_runtime;
mod companion_types;
pub mod diagnostics;
pub mod export_html;
pub mod game_assets_offline;
pub mod geometry;
pub mod hot_reload;
mod item_scan;
mod live_attributes;
mod live_equip;
mod live_ops;
pub mod live_routes;
mod live_spirit_gap;
mod live_uptime;
pub mod open_browser;
pub mod server;
pub mod skill_roadmap;
mod skill_roadmap_acts;
mod skill_roadmap_index;
mod skill_roadmap_loadout;
mod skill_roadmap_meta;
mod skill_roadmap_options;
mod skill_roadmap_options_catalog;
mod skill_roadmap_options_score;
mod skill_roadmap_stage;
pub mod tree_assets;
pub mod tree_progression;
mod tree_progression_schedule;
mod tree_progression_types;
pub mod upstream;

pub use api::{AppState, LoadedGameResources};
pub use companion::{
    BuildAutoInstallEvent, CompanionSseEvent, CompanionState, CompanionStatus, CompanionZone,
    PendingPassive, PendingShareCode, PendingTreeResync, SnapshotClipboardRequest,
    UpdateCompanionRequest,
};
pub use companion_clipboard::{
    ClipboardInspectRequest, ClipboardInspectResponse, evaluate_clipboard_insight_sync,
    handle_companion_clipboard_insight,
};
pub use companion_death::{auto_log_companion_death, format_companion_death_source};
pub use companion_export::{ExportFilterRequest, trigger_companion_live_build_hot_reload};
pub use companion_hud::{
    CompanionHudManager, HudTestRequest, HudTestResponse, build_death_hud_toast,
    build_level_up_hud_toast, build_loot_eval_hud_toast, build_zone_hud_toast,
};
pub use companion_progress::catch_up_character_from_recent_state;
pub use companion_quests::{UpdateCharacterQuestRequest, UpdateCharacterQuestResponse};
pub use companion_routes::CompanionEventStream;
pub use companion_runtime::{
    CompanionRuntimeConfig, handle_client_log_event, handle_clipboard_event,
    start_companion_runtime,
};
pub use diagnostics::{
    ClientLogEventInput, ClientLogPayload, DiagnosticsResponse, LogsQuery, WorkerDiagnosticsView,
};
pub use export_html::{ExportHtmlReport, OfflineBootstrapPayload, export_standalone_html};
pub use geometry::{
    GeometryEdge, GeometryNode, GeometryVariantEffect, TreeBounds, TreeGeometryCache,
    TreeGeometryResponse,
};
pub use hot_reload::{HotReloadEvent, prewarm_ui_caches};
pub use live_routes::{
    LiveAttributeChoice, LiveAttributesRequest, LiveEquipRequest, LiveEquipResponse,
    LiveInitRequest, LiveSkillsRequest, LiveTreeRequest, LiveTreeResyncRequest, LiveTreeToggle,
    LiveUptimeRequest,
};
pub use open_browser::open_in_browser;
pub use server::{
    UiServerHandle, build_ui_router, probe_existing_ui_server, spawn_ui_server,
    wait_for_shutdown_signal,
};
pub use tree_assets::{
    AscendancyBackgroundPlate, CenterBackgroundPlate, OfflineTreeAssets, TreeBackgrounds,
    TreeDecoration, load_offline_tree_assets,
};
pub use upstream::{
    UpstreamManager, UpstreamStatus, compute_update_available, parse_ls_remote_sha,
    spawn_startup_upstream_check, trigger_upstream_apply, trigger_upstream_check,
};
