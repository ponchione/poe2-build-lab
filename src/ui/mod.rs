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

use std::sync::{Mutex, MutexGuard, PoisonError};

pub use api::{AppState, LoadedGameResources};
pub use companion_progress::catch_up_character_from_recent_state;
pub use companion_runtime::{
    CompanionRuntimeConfig, handle_client_log_event, handle_clipboard_event,
    start_companion_runtime,
};
pub use export_html::export_standalone_html;
pub use hot_reload::prewarm_ui_caches;
pub use open_browser::open_in_browser;
pub use server::{
    UiServerHandle, probe_existing_ui_server, spawn_ui_server, wait_for_shutdown_signal,
};

/// Locks `mutex`, carrying on with its data when another thread panicked while holding it.
fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
