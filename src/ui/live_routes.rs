use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use serde::{Deserialize, Serialize};

use crate::character::{LiveInitMode, LiveSkillAction};

use super::api::{ApiError, AppState, OverviewResponse, run_blocking_json};
use super::live_attributes::{confirm_live_attributes_sync, resync_live_tree_sync};
use super::live_ops::{
    equip_live_item_sync, init_live_spec_sync, save_live_tree_sync, update_live_skills_sync,
};
use super::live_uptime::set_live_uptime_sync;

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct LiveInitRequest {
    pub mode: LiveInitMode,
    pub milestone: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct LiveEquipRequest {
    pub raw_text: Option<String>,
    pub slot: Option<String>,
    pub unequip: bool,
    pub milestone: Option<String>,
    /// Slots saved by Save Worn Gear, oldest first; set only for items copied in that mode.
    #[serde(skip)]
    pub scan_order: Option<Vec<String>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct LiveUptimeRequest {
    pub slot: String,
    pub uptime: Option<f64>,
    pub milestone: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LiveEquipResponse {
    pub slug: String,
    pub slot: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replaced_item: Option<String>,
    pub overview: OverviewResponse,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct LiveTreeToggle {
    pub node_id: u32,
    pub allocated: bool,
    pub pool: Option<String>,
    pub attribute: Option<String>,
    pub variant_effect_id: Option<u32>,
}

#[derive(Debug, Deserialize)]
pub struct LiveTreeRequest {
    pub toggle_node: LiveTreeToggle,
    #[serde(default)]
    pub milestone: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct LiveAttributeChoice {
    pub node_id: u32,
    pub attribute: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct LiveAttributesRequest {
    pub choices: Vec<LiveAttributeChoice>,
    pub milestone: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct LiveTreeResyncRequest {
    pub code: Option<String>,
    pub milestone: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct LiveSkillsRequest {
    #[serde(default)]
    pub milestone: Option<String>,
    #[serde(flatten)]
    pub action: LiveSkillAction,
}

pub async fn post_live_init(
    State(state): State<Arc<AppState>>,
    AxumPath(slug): AxumPath<String>,
    Json(body): Json<LiveInitRequest>,
) -> Result<Json<OverviewResponse>, ApiError> {
    run_blocking_json("live init", move || {
        init_live_spec_sync(&state, &slug, body)
    })
    .await
}

pub async fn post_live_equip(
    State(state): State<Arc<AppState>>,
    AxumPath(slug): AxumPath<String>,
    Json(body): Json<LiveEquipRequest>,
) -> Result<Json<LiveEquipResponse>, ApiError> {
    run_blocking_json("live equip", move || {
        equip_live_item_sync(&state, &slug, body)
    })
    .await
}

pub async fn post_live_uptime(
    State(state): State<Arc<AppState>>,
    AxumPath(slug): AxumPath<String>,
    Json(body): Json<LiveUptimeRequest>,
) -> Result<Json<OverviewResponse>, ApiError> {
    run_blocking_json("live uptime", move || {
        set_live_uptime_sync(&state, &slug, body)
    })
    .await
}

pub async fn post_live_tree(
    State(state): State<Arc<AppState>>,
    AxumPath(slug): AxumPath<String>,
    Json(body): Json<LiveTreeRequest>,
) -> Result<Json<OverviewResponse>, ApiError> {
    run_blocking_json("live tree", move || {
        save_live_tree_sync(&state, &slug, body)
    })
    .await
}

pub async fn post_live_attributes(
    State(state): State<Arc<AppState>>,
    AxumPath(slug): AxumPath<String>,
    Json(body): Json<LiveAttributesRequest>,
) -> Result<Json<OverviewResponse>, ApiError> {
    run_blocking_json("live attributes", move || {
        confirm_live_attributes_sync(&state, &slug, body)
    })
    .await
}

pub async fn post_live_tree_resync(
    State(state): State<Arc<AppState>>,
    AxumPath(slug): AxumPath<String>,
    Json(body): Json<LiveTreeResyncRequest>,
) -> Result<Json<OverviewResponse>, ApiError> {
    run_blocking_json("live tree resync", move || {
        resync_live_tree_sync(&state, &slug, body)
    })
    .await
}

pub async fn post_live_skills(
    State(state): State<Arc<AppState>>,
    AxumPath(slug): AxumPath<String>,
    Json(body): Json<LiveSkillsRequest>,
) -> Result<Json<OverviewResponse>, ApiError> {
    run_blocking_json("live skills", move || {
        update_live_skills_sync(&state, &slug, body)
    })
    .await
}
