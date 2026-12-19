use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use serde::{Deserialize, Serialize};

use crate::character::{LiveInitMode, LiveSkillAction};

use super::api::{ApiError, AppState, OverviewResponse, TreeSaveAttributes};
use super::live_ops::{
    equip_live_item_sync, init_live_spec_sync, save_live_tree_sync, update_live_skills_sync,
};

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
}

#[derive(Debug, Clone, Serialize)]
pub struct LiveEquipResponse {
    pub slug: String,
    pub slot: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replaced_item: Option<String>,
    pub auto_initialized: bool,
    pub overview: OverviewResponse,
}

#[derive(Debug, Deserialize)]
pub struct LiveTreeToggle {
    pub node_id: u32,
    pub allocated: bool,
    #[serde(default)]
    pub pool: Option<String>,
    #[serde(default)]
    pub attribute: Option<String>,
    #[serde(default)]
    pub variant_effect_id: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct LiveTreeRequest {
    pub set0: Option<Vec<u32>>,
    pub ascendancy: Option<Vec<u32>>,
    pub weapon_set_1: Option<Vec<u32>>,
    pub weapon_set_2: Option<Vec<u32>>,
    pub weapon_set_3: Option<Vec<u32>>,
    pub attributes: Option<TreeSaveAttributes>,
    pub variants: Option<BTreeMap<String, u32>>,
    pub toggle_node: Option<LiveTreeToggle>,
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
    let state_cloned = Arc::clone(&state);
    let resp = tokio::task::spawn_blocking(move || init_live_spec_sync(&state_cloned, &slug, body))
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("live init task failed: {e}")))??;
    Ok(Json(resp))
}

pub async fn post_live_equip(
    State(state): State<Arc<AppState>>,
    AxumPath(slug): AxumPath<String>,
    Json(body): Json<LiveEquipRequest>,
) -> Result<Json<LiveEquipResponse>, ApiError> {
    let state_cloned = Arc::clone(&state);
    let resp =
        tokio::task::spawn_blocking(move || equip_live_item_sync(&state_cloned, &slug, body))
            .await
            .map_err(|e| ApiError::Internal(anyhow::anyhow!("live equip task failed: {e}")))??;
    Ok(Json(resp))
}

pub async fn post_live_tree(
    State(state): State<Arc<AppState>>,
    AxumPath(slug): AxumPath<String>,
    Json(body): Json<LiveTreeRequest>,
) -> Result<Json<OverviewResponse>, ApiError> {
    let state_cloned = Arc::clone(&state);
    let resp = tokio::task::spawn_blocking(move || save_live_tree_sync(&state_cloned, &slug, body))
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("live tree task failed: {e}")))??;
    Ok(Json(resp))
}

pub async fn post_live_skills(
    State(state): State<Arc<AppState>>,
    AxumPath(slug): AxumPath<String>,
    Json(body): Json<LiveSkillsRequest>,
) -> Result<Json<OverviewResponse>, ApiError> {
    let state_cloned = Arc::clone(&state);
    let resp =
        tokio::task::spawn_blocking(move || update_live_skills_sync(&state_cloned, &slug, body))
            .await
            .map_err(|e| ApiError::Internal(anyhow::anyhow!("live skills task failed: {e}")))??;
    Ok(Json(resp))
}
