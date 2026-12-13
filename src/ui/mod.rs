pub mod api;
pub mod export_html;
pub mod geometry;
pub mod open_browser;
pub mod server;

pub use api::AppState;
pub use export_html::{ExportHtmlReport, OfflineBootstrapPayload, export_standalone_html};
pub use geometry::{
    GeometryEdge, GeometryNode, GeometryVariantEffect, TreeBounds, TreeGeometryCache,
    TreeGeometryResponse,
};
pub use open_browser::open_in_browser;
pub use server::{UiServerHandle, build_ui_router, spawn_ui_server, wait_for_shutdown_signal};
