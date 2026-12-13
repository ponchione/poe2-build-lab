use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use axum::Json;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::buildspec::{BuildSpec, ConfigValue, buildspec_to_xml, load_buildspec_input};
use crate::character::{
    CharacterProfile, CharacterSummary, CreateCharacterOptions, UpdateCharacterOptions,
    character_dir, create_character, current_utc_iso8601, diff_passive_trees,
    get_active_character, list_characters, load_character, save_character, set_active_character,
    update_character, validate_slug,
};
use crate::config::WorkspacePaths;
use crate::copilot::{
    DeathDamageKind, DeathDamageType, DeathLogEntry, DeathLogOptions, DeathLogReport,
    ItemEvalOptions, ItemEvalReport, ItemInputSource, LootEvalRecord, LootEvalVerdict,
    append_loot_eval, build_loot_eval_record, default_death_log_path, evaluate_item_with_supervisor,
    load_loot_evals, normalize_raw_item_text, parse_area_mods, read_death_entries,
    record_death_with_supervisor,
};
use crate::db::{IndexDb, QueryOptions, QueryResponse, default_db_path};
use crate::eval::{EvalOptions, EvalReport, UpstreamPins, evaluate_with_supervisor};
use crate::export::{
    ExportIndex, ExportOptions, ExportWarning, derive_milestone_variant,
    resolve_milestones_to_stage, run_export,
};
use crate::guardrails::{
    AuditOptions, AuditReport, GuardrailsFile, MilestonesFile, OutputKeyRegistry,
    StarterGearProfileFile, audit_spec_with_supervisor, primary_skill_group_for_ws,
};
use crate::optimizer::{
    SensitivityOptions, SensitivityServiceReport, SupportRankOptions, SupportsServiceReport,
    sensitivity_with_supervisor, supports_with_supervisor,
};
use crate::pob::{DeltaNodeAdd, DeltaOverride, OutputScalar, PobSupervisor, WorkerError};
use crate::synergy::{SynergyOptions, SynergyReport, query_synergies};
use crate::tree::{EngineTreeGrants, PassiveGraph, TreeViolation, validate_tree};

use super::geometry::TreeGeometryCache;

/// Shared thread-safe application state backing the loopback `poe2lab ui` HTTP server (§6.13).
pub struct AppState {
    pub paths: WorkspacePaths,
    pub supervisor: Arc<Mutex<PobSupervisor>>,
    pub graph: Arc<PassiveGraph>,
    pub db: Arc<Mutex<IndexDb>>,
    pub geometry_cache: Arc<TreeGeometryCache>,
    pub keys: Arc<OutputKeyRegistry>,
    pub milestones: Arc<MilestonesFile>,
    pub guardrails: Arc<GuardrailsFile>,
    pub starter_profiles: Arc<StarterGearProfileFile>,
    pub export_index: Arc<ExportIndex>,
    pub upstream: UpstreamPins,
    pub boot_timeout: Duration,
    pub request_timeout: Duration,
}

impl AppState {
    /// Load all static indexes and boot one persistent [`PobSupervisor`] for the UI server.
    pub fn initialize(
        paths: WorkspacePaths,
        boot_timeout: Duration,
        request_timeout: Duration,
    ) -> Result<Self> {
        let db_path = default_db_path(&paths);
        if !db_path.is_file() {
            bail!(
                "mechanics index not found at {}; run `poe2lab ingest` first",
                db_path.display()
            );
        }
        let lock = paths.load_vendor_lock()?;
        let upstream = UpstreamPins::from_lock(&lock);
        let graph = Arc::new(PassiveGraph::load_from_workspace(&paths)?);
        let db = IndexDb::open_readonly(&db_path)?;
        let geometry_cache = Arc::new(TreeGeometryCache::load(&paths, &graph, &db)?);
        let keys = Arc::new(OutputKeyRegistry::load_from_workspace(&paths)?);
        let milestones = Arc::new(MilestonesFile::load_from_workspace(&paths)?);
        let guardrails = Arc::new(GuardrailsFile::load_from_workspace(&paths)?);
        let starter_profiles = Arc::new(StarterGearProfileFile::load_from_workspace(&paths)?);
        let export_index = Arc::new(ExportIndex::load(&db)?);
        let supervisor = PobSupervisor::new(paths.clone(), boot_timeout, request_timeout)
            .context("failed to boot persistent PoB2 worker for UI server")?;

        Ok(Self {
            paths,
            supervisor: Arc::new(Mutex::new(supervisor)),
            graph,
            db: Arc::new(Mutex::new(db)),
            geometry_cache,
            keys,
            milestones,
            guardrails,
            starter_profiles,
            export_index,
            upstream,
            boot_timeout,
            request_timeout,
        })
    }
}

// ---------------------------------------------------------------------------
// Structured API Error
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub enum ApiError {
    BadRequest(String),
    NotFound(String),
    Conflict(String),
    TreeIllegal {
        message: String,
        violations: Vec<TreeViolation>,
    },
    Internal(anyhow::Error),
}

impl From<anyhow::Error> for ApiError {
    fn from(err: anyhow::Error) -> Self {
        Self::Internal(err)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        match self {
            Self::BadRequest(msg) => (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": msg, "code": "BAD_REQUEST" })),
            )
                .into_response(),
            Self::NotFound(msg) => (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": msg, "code": "NOT_FOUND" })),
            )
                .into_response(),
            Self::Conflict(msg) => (
                StatusCode::CONFLICT,
                Json(serde_json::json!({ "error": msg, "code": "CONFLICT" })),
            )
                .into_response(),
            Self::TreeIllegal {
                message,
                violations,
            } => (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(serde_json::json!({
                    "error": message,
                    "code": "TREE_ILLEGAL",
                    "legal": false,
                    "violations": violations,
                })),
            )
                .into_response(),
            Self::Internal(err) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({
                    "error": format!("{err:#}"),
                    "code": "INTERNAL_ERROR",
                })),
            )
                .into_response(),
        }
    }
}

// ---------------------------------------------------------------------------
// Request / Response DTOs matching frozen §6.13 JSON contracts & web/
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct HealthResponse {
    pub ok: bool,
    pub pob2_rev: String,
    pub skilltree_rev: String,
    pub active_character: Option<String>,
    pub server_version: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CharactersListResponse {
    pub active_slug: Option<String>,
    pub characters: Vec<CharacterSummary>,
}

#[derive(Debug, Deserialize)]
pub struct CreateCharacterRequest {
    pub slug: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub class: Option<String>,
    #[serde(default)]
    pub ascendancy: Option<String>,
    #[serde(default)]
    pub league: Option<String>,
    #[serde(default)]
    pub current_level: Option<u8>,
    #[serde(default)]
    pub current_milestone: Option<String>,
    #[serde(default)]
    pub guardrail_profile: Option<String>,
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub activate: bool,
}

#[derive(Debug, Deserialize)]
pub struct SetActiveRequest {
    pub slug: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SetActiveResponse {
    pub active_slug: String,
    pub character: CharacterProfile,
}

#[derive(Debug, Deserialize)]
pub struct PatchCharacterRequest {
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub ascendancy: Option<String>,
    #[serde(default)]
    pub league: Option<String>,
    #[serde(default)]
    pub current_level: Option<u8>,
    #[serde(default)]
    pub current_milestone: Option<String>,
    #[serde(default)]
    pub guardrail_profile: Option<String>,
    #[serde(default)]
    pub active_spec: Option<String>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct GeometryQuery {
    #[serde(default)]
    pub class: Option<String>,
    #[serde(default)]
    pub ascendancy: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct OverviewQuery {
    #[serde(default)]
    pub spec: Option<String>,
    #[serde(default)]
    pub milestone: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TreeStateAttributeChoices {
    pub str: Vec<u32>,
    pub dex: Vec<u32>,
    pub int: Vec<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OverviewTreeState {
    pub set0: Vec<u32>,
    pub weapon_set_1: Vec<u32>,
    pub weapon_set_2: Vec<u32>,
    pub weapon_set_3: Vec<u32>,
    pub ascendancy: Vec<u32>,
    pub anointed: Vec<u32>,
    pub attributes: TreeStateAttributeChoices,
    pub variants: BTreeMap<String, u32>,
    pub allocation_order: Vec<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LiveTreeDiffResponse {
    pub only_in_planned: Vec<u32>,
    pub only_in_live: Vec<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StagedMilestoneView {
    pub milestone: String,
    pub level: u8,
    pub set0: Vec<u32>,
    pub weapon_set_1: Vec<u32>,
    pub weapon_set_2: Vec<u32>,
    pub weapon_set_3: Vec<u32>,
    pub ascendancy: Vec<u32>,
    pub point_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct HeadlineStats {
    pub full_dps: f64,
    pub total_dps: f64,
    pub combined_dps: f64,
    pub life: f64,
    pub energy_shield: f64,
    pub mana: f64,
    pub total_ehp: f64,
    pub phys_max_hit: f64,
    pub fire_max_hit: f64,
    pub cold_max_hit: f64,
    pub lightning_max_hit: f64,
    pub chaos_max_hit: Option<f64>,
    pub fire_res: f64,
    pub cold_res: f64,
    pub lightning_res: f64,
    pub chaos_res: f64,
    pub spirit_unreserved: f64,
    pub mana_unreserved: f64,
    pub mana_regen: f64,
    pub life_regen: f64,
    pub str: f64,
    pub dex: f64,
    pub int: f64,
    pub crit_chance: f64,
    pub crit_multi: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct OverviewEvalBlock {
    pub headline: HeadlineStats,
    pub raw_outputs: BTreeMap<String, OutputScalar>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OverviewResponse {
    pub character: CharacterProfile,
    pub spec_source: String,
    pub milestone: String,
    pub spec: BuildSpec,
    pub tree_state: OverviewTreeState,
    pub live_tree_diff: Option<LiveTreeDiffResponse>,
    pub staged_milestones: Vec<StagedMilestoneView>,
    pub eval: OverviewEvalBlock,
    pub audit: Option<AuditReport>,
    pub deaths: Vec<DeathLogEntry>,
    pub loot_evals: Vec<LootEvalRecord>,
}

#[derive(Debug, Deserialize)]
pub struct PreviewAddNode {
    pub id: u32,
    #[serde(default)]
    pub weapon_set: u8,
    #[serde(default)]
    pub attribute: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct EvalPreviewRequest {
    #[serde(default)]
    pub add_nodes: Vec<PreviewAddNode>,
    #[serde(default)]
    pub remove_nodes: Vec<u32>,
    #[serde(default)]
    pub milestone: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct EvalPreviewDeltas {
    pub full_dps: f64,
    pub full_dps_pct: f64,
    pub total_ehp: f64,
    pub total_ehp_pct: f64,
    pub phys_max_hit: f64,
    pub fire_max_hit: f64,
    pub cold_max_hit: f64,
    pub lightning_max_hit: f64,
    pub chaos_max_hit: f64,
    pub life: f64,
    pub energy_shield: f64,
    pub spirit_unreserved: f64,
    pub mana_unreserved: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct EvalPreviewResponse {
    pub legal: bool,
    pub violations: Vec<TreeViolation>,
    pub points_delta: i64,
    pub deltas: EvalPreviewDeltas,
}

#[derive(Debug, Deserialize)]
pub struct TreeSaveAttributes {
    #[serde(default)]
    pub str: Vec<u32>,
    #[serde(default)]
    pub dex: Vec<u32>,
    #[serde(default)]
    pub int: Vec<u32>,
}

#[derive(Debug, Deserialize)]
pub struct TreeSaveRequest {
    #[serde(default)]
    pub set0: Vec<u32>,
    #[serde(default)]
    pub weapon_set_1: Vec<u32>,
    #[serde(default)]
    pub weapon_set_2: Vec<u32>,
    #[serde(default)]
    pub weapon_set_3: Vec<u32>,
    #[serde(default)]
    pub ascendancy: Vec<u32>,
    #[serde(default)]
    pub attributes: Option<TreeSaveAttributes>,
    #[serde(default)]
    pub variants: BTreeMap<String, u32>,
    #[serde(default)]
    pub milestone: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ItemEvalRequest {
    pub raw_text: String,
    #[serde(default)]
    pub slot: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ItemEvalUiResponse {
    pub verdict: LootEvalVerdict,
    pub report: ItemEvalReport,
    pub record: LootEvalRecord,
}

#[derive(Debug, Deserialize)]
pub struct SupportsRequest {
    #[serde(default)]
    pub group_index: Option<usize>,
    #[serde(default)]
    pub top: Option<usize>,
    #[serde(default)]
    pub milestone: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SensitivityRequest {
    #[serde(default)]
    pub milestone: Option<String>,
    #[serde(default)]
    pub weapon_set: Option<u8>,
}

#[derive(Debug, Deserialize)]
pub struct ExportRequest {
    #[serde(default)]
    pub install: bool,
    #[serde(default)]
    pub create_dir: bool,
    #[serde(default)]
    pub install_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExportUiResponse {
    pub share_code: String,
    pub files: Vec<String>,
    pub installed_paths: Vec<String>,
    pub warnings: Vec<ExportWarning>,
}

#[derive(Debug, Deserialize)]
pub struct DeathLogRequest {
    pub damage_type: String,
    #[serde(default = "default_hit_kind")]
    pub kind: String,
    pub source: String,
    #[serde(default)]
    pub area_mods: Vec<String>,
    #[serde(default)]
    pub notes: Option<String>,
}

fn default_hit_kind() -> String {
    "hit".to_string()
}

#[derive(Debug, Deserialize)]
pub struct SearchQuery {
    #[serde(default)]
    pub q: String,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub struct SynergyQuery {
    #[serde(default)]
    pub mechanic: Option<String>,
    #[serde(default)]
    pub include_unverified: Option<bool>,
    #[serde(default)]
    pub limit: Option<usize>,
}

// ---------------------------------------------------------------------------
// Axum Route Handlers
// ---------------------------------------------------------------------------

pub async fn get_health(State(state): State<Arc<AppState>>) -> Result<Json<HealthResponse>, ApiError> {
    let active_character = get_active_character(&state.paths)?;
    Ok(Json(HealthResponse {
        ok: true,
        pob2_rev: state.upstream.pob2_rev.clone(),
        skilltree_rev: state.upstream.skilltree_rev.clone(),
        active_character,
        server_version: env!("CARGO_PKG_VERSION").to_string(),
    }))
}

pub async fn get_characters(
    State(state): State<Arc<AppState>>,
) -> Result<Json<CharactersListResponse>, ApiError> {
    let active_slug = get_active_character(&state.paths)?;
    let characters = list_characters(&state.paths, false)?;
    Ok(Json(CharactersListResponse {
        active_slug,
        characters,
    }))
}

pub async fn post_character(
    State(state): State<Arc<AppState>>,
    Json(body): Json<CreateCharacterRequest>,
) -> Result<(StatusCode, Json<CharacterProfile>), ApiError> {
    let clean_slug = validate_slug(body.slug.trim())
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    if character_dir(&state.paths, &clean_slug)?.exists() {
        return Err(ApiError::Conflict(format!(
            "character '{clean_slug}' already exists"
        )));
    }
    let opts = CreateCharacterOptions {
        slug: clean_slug,
        display_name: body.display_name,
        class: body.class,
        ascendancy: body.ascendancy,
        league: body.league,
        current_level: body.current_level,
        current_milestone: body.current_milestone,
        guardrail_profile: body.guardrail_profile,
        from: body.from,
        tags: body.tags,
        notes: body.notes,
        activate: body.activate,
    };
    let created = create_character(&state.paths, opts)
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    Ok((StatusCode::CREATED, Json(created)))
}

pub async fn post_active_character(
    State(state): State<Arc<AppState>>,
    Json(body): Json<SetActiveRequest>,
) -> Result<Json<SetActiveResponse>, ApiError> {
    let slug = validate_slug(body.slug.trim())
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    if !character_dir(&state.paths, &slug)?.join("character.toml").is_file() {
        return Err(ApiError::NotFound(format!("character '{slug}' not found")));
    }
    let profile = set_active_character(&state.paths, &slug)
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    Ok(Json(SetActiveResponse {
        active_slug: slug,
        character: profile,
    }))
}

pub async fn patch_character(
    State(state): State<Arc<AppState>>,
    AxumPath(slug): AxumPath<String>,
    Json(body): Json<PatchCharacterRequest>,
) -> Result<Json<CharacterProfile>, ApiError> {
    let clean_slug =
        validate_slug(slug.trim()).map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    if !character_dir(&state.paths, &clean_slug)?
        .join("character.toml")
        .is_file()
    {
        return Err(ApiError::NotFound(format!(
            "character '{clean_slug}' not found"
        )));
    }

    let opts = UpdateCharacterOptions {
        display_name: body.display_name,
        ascendancy: body.ascendancy.map(|raw| {
            let t = raw.trim().to_string();
            if t.is_empty() { None } else { Some(t) }
        }),
        league: body.league,
        current_level: body.current_level,
        current_milestone: body.current_milestone,
        guardrail_profile: body.guardrail_profile,
        active_spec: body.active_spec,
        tags: body.tags,
        notes: body.notes.map(|raw| {
            let t = raw.trim().to_string();
            if t.is_empty() { None } else { Some(t) }
        }),
    };
    let updated = update_character(&state.paths, &clean_slug, opts)
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    Ok(Json(updated))
}

pub async fn get_tree_geometry(
    State(state): State<Arc<AppState>>,
    Query(query): Query<GeometryQuery>,
) -> Result<Response, ApiError> {
    let (class_name, asc_opt) = match query.class.as_deref().map(str::trim).filter(|s| !s.is_empty())
    {
        Some(cls) => (cls.to_string(), query.ascendancy.clone()),
        None => {
            if let Some(active) = get_active_character(&state.paths)? {
                let prof = load_character(&state.paths, &active)?;
                (
                    prof.class,
                    query.ascendancy.or(prof.ascendancy),
                )
            } else {
                ("Witch".to_string(), query.ascendancy)
            }
        }
    };

    let geom = state
        .geometry_cache
        .get_or_build(&state.graph, &class_name, asc_opt.as_deref())
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    let json_bytes = serde_json::to_vec(geom.as_ref())
        .context("failed to serialize tree geometry response")?;
    Ok((
        StatusCode::OK,
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        json_bytes,
    )
        .into_response())
}

pub async fn get_overview(
    State(state): State<Arc<AppState>>,
    AxumPath(slug): AxumPath<String>,
    Query(query): Query<OverviewQuery>,
) -> Result<Json<OverviewResponse>, ApiError> {
    let state_cloned = Arc::clone(&state);
    let resp = tokio::task::spawn_blocking(move || {
        let spec_src = query.spec.as_deref().unwrap_or("planned");
        compute_overview_sync(
            &state_cloned,
            &slug,
            spec_src,
            query.milestone.as_deref(),
        )
    })
    .await
    .map_err(|e| ApiError::Internal(anyhow::anyhow!("overview worker task failed: {e}")))??;
    Ok(Json(resp))
}

pub async fn post_eval_preview(
    State(state): State<Arc<AppState>>,
    AxumPath(slug): AxumPath<String>,
    Json(body): Json<EvalPreviewRequest>,
) -> Result<Json<EvalPreviewResponse>, ApiError> {
    let state_cloned = Arc::clone(&state);
    let resp = tokio::task::spawn_blocking(move || eval_preview_sync(&state_cloned, &slug, body))
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("eval-preview task failed: {e}")))??;
    Ok(Json(resp))
}

pub async fn post_tree_save(
    State(state): State<Arc<AppState>>,
    AxumPath(slug): AxumPath<String>,
    Json(body): Json<TreeSaveRequest>,
) -> Result<Json<OverviewResponse>, ApiError> {
    let state_cloned = Arc::clone(&state);
    let resp = tokio::task::spawn_blocking(move || save_tree_sync(&state_cloned, &slug, body))
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("tree/save task failed: {e}")))??;
    Ok(Json(resp))
}

pub async fn post_item_eval(
    State(state): State<Arc<AppState>>,
    AxumPath(slug): AxumPath<String>,
    Json(body): Json<ItemEvalRequest>,
) -> Result<Json<ItemEvalUiResponse>, ApiError> {
    let state_cloned = Arc::clone(&state);
    let resp = tokio::task::spawn_blocking(move || item_eval_sync(&state_cloned, &slug, body))
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("item-eval task failed: {e}")))??;
    Ok(Json(resp))
}

pub async fn post_supports(
    State(state): State<Arc<AppState>>,
    AxumPath(slug): AxumPath<String>,
    Json(body): Json<SupportsRequest>,
) -> Result<Json<SupportsServiceReport>, ApiError> {
    let state_cloned = Arc::clone(&state);
    let resp = tokio::task::spawn_blocking(move || supports_sync(&state_cloned, &slug, body))
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("supports task failed: {e}")))??;
    Ok(Json(resp))
}

pub async fn post_sensitivity(
    State(state): State<Arc<AppState>>,
    AxumPath(slug): AxumPath<String>,
    Json(body): Json<SensitivityRequest>,
) -> Result<Json<SensitivityServiceReport>, ApiError> {
    let state_cloned = Arc::clone(&state);
    let resp = tokio::task::spawn_blocking(move || sensitivity_sync(&state_cloned, &slug, body))
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("sensitivity task failed: {e}")))??;
    Ok(Json(resp))
}

pub async fn post_export(
    State(state): State<Arc<AppState>>,
    AxumPath(slug): AxumPath<String>,
    Json(body): Json<ExportRequest>,
) -> Result<Json<ExportUiResponse>, ApiError> {
    let state_cloned = Arc::clone(&state);
    let resp = tokio::task::spawn_blocking(move || export_sync(&state_cloned, &slug, body))
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("export task failed: {e}")))??;
    Ok(Json(resp))
}

pub async fn post_death_log(
    State(state): State<Arc<AppState>>,
    AxumPath(slug): AxumPath<String>,
    Json(body): Json<DeathLogRequest>,
) -> Result<Json<DeathLogReport>, ApiError> {
    let state_cloned = Arc::clone(&state);
    let resp = tokio::task::spawn_blocking(move || death_log_sync(&state_cloned, &slug, body))
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("deaths task failed: {e}")))??;
    Ok(Json(resp))
}

pub async fn get_search(
    State(state): State<Arc<AppState>>,
    Query(query): Query<SearchQuery>,
) -> Result<Json<QueryResponse>, ApiError> {
    let q_trimmed = query.q.trim().to_string();
    if q_trimmed.is_empty() {
        return Err(ApiError::BadRequest("query param `q` must not be empty".to_string()));
    }
    let kind = query
        .kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let limit = query.limit.unwrap_or(20).clamp(1, 100);
    let db_arc = Arc::clone(&state.db);
    let resp = tokio::task::spawn_blocking(move || {
        let db = db_arc
            .lock()
            .map_err(|_| anyhow::anyhow!("index db mutex poisoned"))?;
        db.query(&q_trimmed, &QueryOptions { kind, scope: None, limit })
    })
    .await
    .map_err(|e| ApiError::Internal(anyhow::anyhow!("search task failed: {e}")))?
    .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    Ok(Json(resp))
}

pub async fn get_synergy(
    State(state): State<Arc<AppState>>,
    Query(query): Query<SynergyQuery>,
) -> Result<Json<SynergyReport>, ApiError> {
    let opts = SynergyOptions {
        mechanic: query
            .mechanic
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
        include_unverified: query.include_unverified.unwrap_or(false),
        limit: query.limit.unwrap_or(20).clamp(1, 100),
    };
    let db_arc = Arc::clone(&state.db);
    let resp = tokio::task::spawn_blocking(move || {
        let db = db_arc
            .lock()
            .map_err(|_| anyhow::anyhow!("index db mutex poisoned"))?;
        query_synergies(&db, &opts)
    })
    .await
    .map_err(|e| ApiError::Internal(anyhow::anyhow!("synergy task failed: {e}")))?
    .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    Ok(Json(resp))
}

// ---------------------------------------------------------------------------
// Synchronous Service Implementations (executed inside spawn_blocking)
// ---------------------------------------------------------------------------

fn resolve_char_profile_and_spec_path(
    paths: &WorkspacePaths,
    slug: &str,
    spec_source: &str,
) -> Result<(String, CharacterProfile, PathBuf, String), ApiError> {
    let clean_slug =
        validate_slug(slug.trim()).map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    let dir = character_dir(paths, &clean_slug)?;
    if !dir.join("character.toml").is_file() {
        return Err(ApiError::NotFound(format!(
            "character '{clean_slug}' not found"
        )));
    }
    let profile = load_character(paths, &clean_slug)?;
    let (norm_source, rel_file) = match spec_source.trim().to_ascii_lowercase().as_str() {
        "" | "planned" => ("planned".to_string(), "spec.toml"),
        "live" => ("live".to_string(), "live.toml"),
        other => {
            return Err(ApiError::BadRequest(format!(
                "invalid spec source '{other}' (expected 'planned' or 'live')"
            )));
        }
    };
    let spec_path = dir.join(rel_file);
    if !spec_path.is_file() {
        return Err(ApiError::NotFound(format!(
            "{norm_source} spec '{}' not found for character '{clean_slug}'",
            spec_path.display()
        )));
    }
    Ok((clean_slug, profile, spec_path, norm_source))
}

fn ensure_loaded_base_xml(sup: &mut PobSupervisor, xml: &str) -> Result<(), WorkerError> {
    if sup.last_base_xml() == Some(xml)
        && sup.committed_mutations().is_empty()
        && sup.current_state_id().is_some()
    {
        return Ok(());
    }
    sup.load_xml(xml).map(|_| ())
}

pub fn compute_overview_sync(
    state: &AppState,
    slug: &str,
    spec_source: &str,
    milestone_override: Option<&str>,
) -> Result<OverviewResponse, ApiError> {
    let (clean_slug, profile, spec_path, norm_source) =
        resolve_char_profile_and_spec_path(&state.paths, slug, spec_source)?;

    let effective_milestone = milestone_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&profile.current_milestone)
        .to_string();
    state
        .milestones
        .get(&effective_milestone)
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;

    let spec_path_str = spec_path.display().to_string();
    let loaded = load_buildspec_input(&spec_path_str, Some(&effective_milestone), Some(&state.paths))
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    let spec = loaded.spec;

    let (audit_report, eval_report) = {
        let mut sup = state
            .supervisor
            .lock()
            .map_err(|_| anyhow::anyhow!("PoB2 supervisor mutex poisoned"))?;
        let db = state
            .db
            .lock()
            .map_err(|_| anyhow::anyhow!("index db mutex poisoned"))?;

        let audit_opts = AuditOptions {
            profile: Some(profile.guardrail_profile.clone()),
            milestone: Some(effective_milestone.clone()),
            strict_ws_pool: true,
            skip_starter_gear: false,
        };
        let audit_res = audit_spec_with_supervisor(
            &state.paths,
            &mut sup,
            &state.graph,
            &db,
            &state.keys,
            &state.milestones,
            &state.guardrails,
            &state.starter_profiles,
            loaded.source.clone(),
            loaded.format,
            &spec,
            &audit_opts,
        );
        let audit_opt = match audit_res {
            Ok(report) => Some(report),
            Err(err) => {
                warn!(slug = %clean_slug, error = %err, "audit failed while building UI overview");
                None
            }
        };

        let primary_ws = spec.character.weapon_set.clamp(1, 3);
        let primary_group = primary_skill_group_for_ws(&spec, primary_ws);
        let eval_opts = EvalOptions {
            milestone: Some(effective_milestone.clone()),
            weapon_set: Some(primary_ws),
            main_socket_group: Some(primary_group),
        };
        let eval_report =
            evaluate_with_supervisor(&state.paths, &mut sup, &spec_path_str, &eval_opts)
                .with_context(|| {
                    format!("failed to evaluate '{clean_slug}' for overview ({norm_source})")
                })?;

        (audit_opt, eval_report)
    };

    let staged_milestones = build_staged_milestones_sync(state, &spec, &spec_path, &profile)?;
    let tree_state = build_overview_tree_state(&state.graph, &spec, &eval_report);
    let live_tree_diff = compute_live_tree_diff(&state.paths, &state.graph, &clean_slug)?;

    let mut deaths = read_death_entries(&default_death_log_path(&state.paths, &clean_slug)?)?;
    deaths.reverse();

    let mut loot_evals = load_loot_evals(&state.paths, &clean_slug)?;
    loot_evals.reverse();

    let headline = build_headline_stats(&eval_report);
    let eval = OverviewEvalBlock {
        headline,
        raw_outputs: eval_report.outputs,
        warnings: eval_report.warnings,
    };

    Ok(OverviewResponse {
        character: profile,
        spec_source: norm_source,
        milestone: effective_milestone,
        spec,
        tree_state,
        live_tree_diff,
        staged_milestones,
        eval,
        audit: audit_report,
        deaths,
        loot_evals,
    })
}

fn build_staged_milestones_sync(
    state: &AppState,
    spec: &BuildSpec,
    spec_path: &Path,
    profile: &CharacterProfile,
) -> Result<Vec<StagedMilestoneView>> {
    let target_milestone = if spec.meta.milestone.trim().is_empty() {
        profile.current_milestone.as_str()
    } else {
        spec.meta.milestone.trim()
    };
    let guardrail_profile = state
        .guardrails
        .get(&profile.guardrail_profile)
        .or_else(|_| state.guardrails.get(&state.guardrails.default_profile))?;

    let milestone_names = resolve_milestones_to_stage(&state.milestones, target_milestone, None)?;
    let db = state
        .db
        .lock()
        .map_err(|_| anyhow::anyhow!("index db mutex poisoned"))?;

    let mut staged = Vec::with_capacity(milestone_names.len());
    for (idx, ms_name) in milestone_names.iter().enumerate() {
        let ms_profile = state.milestones.get(ms_name)?;
        let derived = derive_milestone_variant(
            spec,
            Some(spec_path),
            ms_profile,
            guardrail_profile,
            &state.starter_profiles,
            &state.graph,
            &state.export_index,
            &db,
            false,
            idx,
        )?;
        let (set0, ascendancy) = split_set0_and_ascendancy(&state.graph, &derived.spec);
        let ws_max = derived
            .spec
            .tree
            .weapon_set_1
            .len()
            .max(derived.spec.tree.weapon_set_2.len())
            .max(derived.spec.tree.weapon_set_3.len());
        let point_count = set0.len() + ws_max;
        staged.push(StagedMilestoneView {
            milestone: derived.milestone,
            level: derived.level,
            set0,
            weapon_set_1: derived.spec.tree.weapon_set_1,
            weapon_set_2: derived.spec.tree.weapon_set_2,
            weapon_set_3: derived.spec.tree.weapon_set_3,
            ascendancy,
            point_count,
        });
    }
    Ok(staged)
}

fn split_set0_and_ascendancy(graph: &PassiveGraph, spec: &BuildSpec) -> (Vec<u32>, Vec<u32>) {
    let mut set0 = Vec::new();
    let mut ascendancy = Vec::new();
    for &nid in &spec.tree.nodes {
        let Some(node) = graph.node(nid) else {
            set0.push(nid);
            continue;
        };
        if node.is_start_node() {
            continue;
        }
        if node.ascendancy_id.is_some() {
            ascendancy.push(nid);
        } else {
            set0.push(nid);
        }
    }
    (set0, ascendancy)
}

fn build_overview_tree_state(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    eval: &EvalReport,
) -> OverviewTreeState {
    let (set0, ascendancy) = split_set0_and_ascendancy(graph, spec);

    let mut explicit_nodes: BTreeSet<u32> = BTreeSet::new();
    explicit_nodes.extend(spec.tree.nodes.iter().copied());
    explicit_nodes.extend(spec.tree.weapon_set_1.iter().copied());
    explicit_nodes.extend(spec.tree.weapon_set_2.iter().copied());
    explicit_nodes.extend(spec.tree.weapon_set_3.iter().copied());
    if let Some(cls) = graph.class(&spec.character.class) {
        explicit_nodes.insert(cls.start_node_id);
        if !spec.character.ascendancy.is_empty()
            && let Some(asc) = graph.ascendancy(&spec.character.ascendancy)
        {
            explicit_nodes.insert(asc.start_node_id);
        }
    }

    let mut anointed_set: BTreeSet<u32> = BTreeSet::new();
    for cov in &eval.coverage.passives {
        if !explicit_nodes.contains(&cov.node_id) {
            anointed_set.insert(cov.node_id);
        }
    }
    // Cross-check equipped items for `Allocates <Notable>` in case a granted notable had 0 lines.
    for item in &spec.items {
        if item.slot.is_none() {
            continue;
        }
        for line in item.raw.lines() {
            let trimmed = line.trim();
            let stripped = strip_braces_prefix(trimmed);
            if let Some(rest) = stripped
                .get(..10)
                .filter(|p| p.eq_ignore_ascii_case("allocates "))
                .map(|_| stripped[10..].trim())
            {
                let clean_name = rest
                    .trim_end_matches("(enchant)")
                    .trim_end_matches("(implicit)")
                    .trim_end_matches("(crafted)")
                    .trim();
                for (&nid, node) in graph.nodes() {
                    if node.is_notable
                        && !node.is_blighted
                        && node.name.eq_ignore_ascii_case(clean_name)
                    {
                        anointed_set.insert(nid);
                    }
                }
            }
        }
    }

    let variants: BTreeMap<String, u32> = spec
        .tree
        .variants
        .iter()
        .map(|(&k, &v)| (k.to_string(), v))
        .collect();
    let allocation_order = if spec.tree.allocation_order.is_empty() {
        set0.clone()
    } else {
        spec.tree.allocation_order.clone()
    };

    OverviewTreeState {
        set0,
        weapon_set_1: spec.tree.weapon_set_1.clone(),
        weapon_set_2: spec.tree.weapon_set_2.clone(),
        weapon_set_3: spec.tree.weapon_set_3.clone(),
        ascendancy,
        anointed: anointed_set.into_iter().collect(),
        attributes: TreeStateAttributeChoices {
            str: spec.tree.attributes.str.clone(),
            dex: spec.tree.attributes.dex.clone(),
            int: spec.tree.attributes.int.clone(),
        },
        variants,
        allocation_order,
    }
}

fn strip_braces_prefix(mut s: &str) -> &str {
    while s.starts_with('{') {
        let Some(end) = s.find('}') else {
            break;
        };
        s = s[end + 1..].trim_start();
    }
    s
}

fn compute_live_tree_diff(
    paths: &WorkspacePaths,
    graph: &PassiveGraph,
    slug: &str,
) -> Result<Option<LiveTreeDiffResponse>> {
    let dir = character_dir(paths, slug)?;
    let planned_path = dir.join("spec.toml");
    let live_path = dir.join("live.toml");
    if !planned_path.is_file() || !live_path.is_file() {
        return Ok(None);
    }
    let planned = load_buildspec_input(&planned_path.display().to_string(), None, Some(paths))?;
    let live = load_buildspec_input(&live_path.display().to_string(), None, Some(paths))?;
    let diff = diff_passive_trees(graph, &live.spec, &planned.spec);
    Ok(Some(LiveTreeDiffResponse {
        only_in_planned: diff.added.into_iter().map(|n| n.id).collect(),
        only_in_live: diff.removed.into_iter().map(|n| n.id).collect(),
    }))
}

fn build_headline_stats(eval: &EvalReport) -> HeadlineStats {
    let finite = |key: &str| -> f64 {
        eval.get_f64(key)
            .filter(|v| v.is_finite())
            .unwrap_or(0.0)
    };
    let chaos_max_hit = eval
        .get_f64("ChaosMaximumHitTaken")
        .filter(|v| v.is_finite());

    HeadlineStats {
        full_dps: finite("FullDPS"),
        total_dps: finite("TotalDPS"),
        combined_dps: finite("CombinedDPS"),
        life: finite("Life"),
        energy_shield: finite("EnergyShield"),
        mana: finite("Mana"),
        total_ehp: finite("TotalEHP"),
        phys_max_hit: finite("PhysicalMaximumHitTaken"),
        fire_max_hit: finite("FireMaximumHitTaken"),
        cold_max_hit: finite("ColdMaximumHitTaken"),
        lightning_max_hit: finite("LightningMaximumHitTaken"),
        chaos_max_hit,
        fire_res: finite("FireResist"),
        cold_res: finite("ColdResist"),
        lightning_res: finite("LightningResist"),
        chaos_res: finite("ChaosResist"),
        spirit_unreserved: finite("SpiritUnreserved"),
        mana_unreserved: finite("ManaUnreserved"),
        mana_regen: eval
            .get_f64("ManaRegenRecovery")
            .or_else(|| eval.get_f64("ManaRegen"))
            .filter(|v| v.is_finite())
            .unwrap_or(0.0),
        life_regen: eval
            .get_f64("LifeRegenRecovery")
            .or_else(|| eval.get_f64("LifeRegen"))
            .filter(|v| v.is_finite())
            .unwrap_or(0.0),
        str: finite("Str"),
        dex: finite("Dex"),
        int: finite("Int"),
        crit_chance: finite("CritChance"),
        crit_multi: finite("CritMultiplier") * 100.0,
    }
}

fn normalize_pob2_attr_choice(raw: &str) -> Result<&'static str, ApiError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "str" | "strength" => Ok("Strength"),
        "dex" | "dexterity" => Ok("Dexterity"),
        "int" | "intelligence" => Ok("Intelligence"),
        other => Err(ApiError::BadRequest(format!(
            "invalid attribute choice '{other}' (expected str, dex, or int)"
        ))),
    }
}

fn eval_preview_sync(
    state: &AppState,
    slug: &str,
    body: EvalPreviewRequest,
) -> Result<EvalPreviewResponse, ApiError> {
    let (_, profile, spec_path, _) =
        resolve_char_profile_and_spec_path(&state.paths, slug, "planned")?;
    let effective_milestone = body
        .milestone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&profile.current_milestone)
        .to_string();
    let ms_profile = state
        .milestones
        .get(&effective_milestone)
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    let milestone_ctx = ms_profile.to_milestone_context();

    let loaded = load_buildspec_input(
        &spec_path.display().to_string(),
        Some(&effective_milestone),
        Some(&state.paths),
    )
    .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    let base_spec = loaded.spec;
    let mut candidate_spec = base_spec.clone();

    let mut remove_set: BTreeSet<u32> = body.remove_nodes.iter().copied().collect();
    for add in &body.add_nodes {
        if add.weapon_set > 3 {
            return Err(ApiError::BadRequest(format!(
                "invalid weapon_set {} for node {}",
                add.weapon_set, add.id
            )));
        }
        // Remove prior placement if moving/re-assigning an already-allocated node.
        let was_allocated = candidate_spec.tree.nodes.contains(&add.id)
            || candidate_spec.tree.weapon_set_1.contains(&add.id)
            || candidate_spec.tree.weapon_set_2.contains(&add.id)
            || candidate_spec.tree.weapon_set_3.contains(&add.id);
        if was_allocated {
            remove_set.insert(add.id);
        }
    }

    // Apply removals to candidate_spec
    for &nid in &remove_set {
        candidate_spec.tree.nodes.retain(|&id| id != nid);
        candidate_spec.tree.weapon_set_1.retain(|&id| id != nid);
        candidate_spec.tree.weapon_set_2.retain(|&id| id != nid);
        candidate_spec.tree.weapon_set_3.retain(|&id| id != nid);
        candidate_spec.tree.attributes.str.retain(|&id| id != nid);
        candidate_spec.tree.attributes.dex.retain(|&id| id != nid);
        candidate_spec.tree.attributes.int.retain(|&id| id != nid);
        candidate_spec.tree.variants.remove(&nid);
    }

    // Apply additions to candidate_spec
    let mut delta_adds: Vec<DeltaNodeAdd> = Vec::with_capacity(body.add_nodes.len());
    let mut edited_non_zero_ws: BTreeSet<u8> = BTreeSet::new();
    for add in &body.add_nodes {
        match add.weapon_set {
            0 => candidate_spec.tree.nodes.push(add.id),
            1 => {
                candidate_spec.tree.weapon_set_1.push(add.id);
                edited_non_zero_ws.insert(1);
            }
            2 => {
                candidate_spec.tree.weapon_set_2.push(add.id);
                edited_non_zero_ws.insert(2);
            }
            3 => {
                candidate_spec.tree.weapon_set_3.push(add.id);
                edited_non_zero_ws.insert(3);
            }
            _ => {}
        }
        let mut attr_opt: Option<String> = None;
        if let Some(ref raw_attr) = add.attribute {
            let pob_attr = normalize_pob2_attr_choice(raw_attr)?;
            attr_opt = Some(pob_attr.to_string());
            match pob_attr {
                "Strength" => candidate_spec.tree.attributes.str.push(add.id),
                "Dexterity" => candidate_spec.tree.attributes.dex.push(add.id),
                "Intelligence" => candidate_spec.tree.attributes.int.push(add.id),
                _ => {}
            }
        }
        delta_adds.push(DeltaNodeAdd {
            node_id: add.id,
            alloc_mode: add.weapon_set,
            attribute: attr_opt,
        });
    }

    let base_grants = EngineTreeGrants::infer_from_tree(&state.graph, &base_spec);
    let base_validation = validate_tree(&state.graph, &base_spec, &milestone_ctx, &base_grants);
    let cand_grants = EngineTreeGrants::infer_from_tree(&state.graph, &candidate_spec);
    let cand_validation = validate_tree(&state.graph, &candidate_spec, &milestone_ctx, &cand_grants);

    let mut points_delta = cand_validation.budget.total_points_used as i64
        - base_validation.budget.total_points_used as i64;
    if points_delta == 0 {
        points_delta = cand_validation.budget.ascendancy_points_used as i64
            - base_validation.budget.ascendancy_points_used as i64;
    }

    if !cand_validation.legal {
        return Ok(EvalPreviewResponse {
            legal: false,
            violations: cand_validation.violations,
            points_delta,
            deltas: EvalPreviewDeltas::default(),
        });
    }

    let target_ws = if edited_non_zero_ws.len() == 1 {
        *edited_non_zero_ws.iter().next().expect("single ws")
    } else {
        base_spec.character.weapon_set.clamp(1, 3)
    };
    let primary_group = primary_skill_group_for_ws(&base_spec, target_ws);

    let base_xml = buildspec_to_xml(&base_spec, &milestone_ctx)
        .context("failed to render base XML for eval-preview")?;

    let remove_list: Vec<u32> = remove_set.into_iter().collect();
    let baseline_override = DeltaOverride {
        weapon_set: Some(target_ws),
        main_socket_group: Some(primary_group),
        use_full_dps: Some(true),
        ..Default::default()
    };
    let candidate_override = DeltaOverride {
        add_nodes: if delta_adds.is_empty() {
            None
        } else {
            Some(delta_adds)
        },
        remove_nodes: if remove_list.is_empty() {
            None
        } else {
            Some(remove_list)
        },
        weapon_set: Some(target_ws),
        main_socket_group: Some(primary_group),
        use_full_dps: Some(true),
        ..Default::default()
    };

    let results = {
        let mut sup = state
            .supervisor
            .lock()
            .map_err(|_| anyhow::anyhow!("PoB2 supervisor mutex poisoned"))?;
        ensure_loaded_base_xml(&mut sup, &base_xml)
            .map_err(|e| anyhow::anyhow!("PoB2 worker failed to load base build: {e}"))?;
        sup.delta(&[baseline_override, candidate_override])
            .map_err(|e| anyhow::anyhow!("PoB2 Tier A delta failed: {e}"))?
    };

    let base_out = results
        .first()
        .ok_or_else(|| anyhow::anyhow!("missing baseline delta result"))?;
    let cand_out = results
        .get(1)
        .ok_or_else(|| anyhow::anyhow!("missing candidate delta result"))?;

    let val = |res: &crate::pob::DeltaResult, key: &str| -> f64 {
        res.get_f64(key).filter(|v| v.is_finite()).unwrap_or(0.0)
    };
    let pct = |base_v: f64, delta_v: f64| -> f64 {
        if base_v.abs() > 1e-9 {
            (delta_v / base_v.abs()) * 100.0
        } else {
            0.0
        }
    };

    let base_dps = val(base_out, "FullDPS");
    let cand_dps = val(cand_out, "FullDPS");
    let dps_delta = cand_dps - base_dps;

    let base_ehp = val(base_out, "TotalEHP");
    let cand_ehp = val(cand_out, "TotalEHP");
    let ehp_delta = cand_ehp - base_ehp;

    let deltas = EvalPreviewDeltas {
        full_dps: dps_delta,
        full_dps_pct: pct(base_dps, dps_delta),
        total_ehp: ehp_delta,
        total_ehp_pct: pct(base_ehp, ehp_delta),
        phys_max_hit: val(cand_out, "PhysicalMaximumHitTaken")
            - val(base_out, "PhysicalMaximumHitTaken"),
        fire_max_hit: val(cand_out, "FireMaximumHitTaken") - val(base_out, "FireMaximumHitTaken"),
        cold_max_hit: val(cand_out, "ColdMaximumHitTaken") - val(base_out, "ColdMaximumHitTaken"),
        lightning_max_hit: val(cand_out, "LightningMaximumHitTaken")
            - val(base_out, "LightningMaximumHitTaken"),
        chaos_max_hit: val(cand_out, "ChaosMaximumHitTaken")
            - val(base_out, "ChaosMaximumHitTaken"),
        life: val(cand_out, "Life") - val(base_out, "Life"),
        energy_shield: val(cand_out, "EnergyShield") - val(base_out, "EnergyShield"),
        spirit_unreserved: val(cand_out, "SpiritUnreserved") - val(base_out, "SpiritUnreserved"),
        mana_unreserved: val(cand_out, "ManaUnreserved") - val(base_out, "ManaUnreserved"),
    };

    Ok(EvalPreviewResponse {
        legal: true,
        violations: Vec::new(),
        points_delta,
        deltas,
    })
}

fn save_tree_sync(
    state: &AppState,
    slug: &str,
    body: TreeSaveRequest,
) -> Result<OverviewResponse, ApiError> {
    let (clean_slug, mut profile, spec_path, _) =
        resolve_char_profile_and_spec_path(&state.paths, slug, "planned")?;
    let effective_milestone = body
        .milestone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&profile.current_milestone)
        .to_string();
    let ms_profile = state
        .milestones
        .get(&effective_milestone)
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    let milestone_ctx = ms_profile.to_milestone_context();

    let loaded = load_buildspec_input(&spec_path.display().to_string(), None, Some(&state.paths))
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    let mut candidate_spec = loaded.spec;

    let mut merged_set0 = Vec::with_capacity(body.set0.len() + body.ascendancy.len());
    let mut seen_set0 = BTreeSet::new();
    for nid in body.set0.into_iter().chain(body.ascendancy) {
        if seen_set0.insert(nid) {
            merged_set0.push(nid);
        }
    }
    candidate_spec.tree.nodes = merged_set0;
    candidate_spec.tree.weapon_set_1 = body.weapon_set_1;
    candidate_spec.tree.weapon_set_2 = body.weapon_set_2;
    candidate_spec.tree.weapon_set_3 = body.weapon_set_3;

    if let Some(attrs) = body.attributes {
        candidate_spec.tree.attributes.str = attrs.str;
        candidate_spec.tree.attributes.dex = attrs.dex;
        candidate_spec.tree.attributes.int = attrs.int;
    }

    let mut parsed_variants = BTreeMap::new();
    for (k, v) in body.variants {
        let nid: u32 = k
            .trim()
            .parse()
            .map_err(|_| ApiError::BadRequest(format!("invalid variant node ID '{k}'")))?;
        parsed_variants.insert(nid, v);
    }
    candidate_spec.tree.variants = parsed_variants;

    let grants = EngineTreeGrants::infer_from_tree(&state.graph, &candidate_spec);
    let validation = validate_tree(&state.graph, &candidate_spec, &milestone_ctx, &grants);
    if !validation.legal {
        let summary = validation
            .violations
            .first()
            .map(|v| v.message.clone())
            .unwrap_or_else(|| "Passive tree failed 8-rule legality check".to_string());
        return Err(ApiError::TreeIllegal {
            message: summary,
            violations: validation.violations,
        });
    }

    // Verify PoB2 accepts the updated spec without dropping any passives before writing.
    let xml = buildspec_to_xml(&candidate_spec, &milestone_ctx)
        .context("failed to render XML for saved passive tree")?;
    {
        let mut sup = state
            .supervisor
            .lock()
            .map_err(|_| anyhow::anyhow!("PoB2 supervisor mutex poisoned"))?;
        sup.load_xml(&xml).map_err(|e| match e {
            WorkerError::AppliedStateMismatch { report, .. } => ApiError::BadRequest(format!(
                "PoB2 engine rejected saved passive tree: {}",
                report.mismatch_summary()
            )),
            other => ApiError::Internal(anyhow::anyhow!(
                "PoB2 worker failed validating saved tree: {other}"
            )),
        })?;
    }

    let toml_text = candidate_spec
        .to_toml_string()
        .context("failed to serialize updated BuildSpec")?;
    fs::write(&spec_path, toml_text)
        .with_context(|| format!("failed to write {}", spec_path.display()))?;

    profile.updated_at = current_utc_iso8601();
    save_character(&state.paths, &profile)?;

    compute_overview_sync(state, &clean_slug, "planned", Some(&effective_milestone))
}

fn item_eval_sync(
    state: &AppState,
    slug: &str,
    body: ItemEvalRequest,
) -> Result<ItemEvalUiResponse, ApiError> {
    let (clean_slug, profile, spec_path, _) =
        resolve_char_profile_and_spec_path(&state.paths, slug, "planned")?;
    let active_spec_path = character_dir(&state.paths, &clean_slug)?
        .join(&profile.active_spec);
    let target_path = if active_spec_path.is_file() {
        active_spec_path
    } else {
        spec_path
    };

    let normalized = normalize_raw_item_text(&body.raw_text)
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    let opts = ItemEvalOptions {
        slot: body
            .slot
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
        milestone: Some(profile.current_milestone.clone()),
    };

    let report = {
        let mut sup = state
            .supervisor
            .lock()
            .map_err(|_| anyhow::anyhow!("PoB2 supervisor mutex poisoned"))?;
        evaluate_item_with_supervisor(
            &state.paths,
            &mut sup,
            &target_path.display().to_string(),
            &normalized,
            ItemInputSource::Inline,
            &opts,
        )
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?
    };

    let existing_count = load_loot_evals(&state.paths, &clean_slug)
        .map(|v| v.len())
        .unwrap_or(0);
    let record_id = format!("loot-{:04}", existing_count + 1);
    let record = build_loot_eval_record(record_id, normalized, report.clone());
    append_loot_eval(&state.paths, &clean_slug, &record)?;

    Ok(ItemEvalUiResponse {
        verdict: record.verdict,
        report,
        record,
    })
}

fn supports_sync(
    state: &AppState,
    slug: &str,
    body: SupportsRequest,
) -> Result<SupportsServiceReport, ApiError> {
    let (_, profile, spec_path, _) =
        resolve_char_profile_and_spec_path(&state.paths, slug, "planned")?;
    let milestone = body
        .milestone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&profile.current_milestone)
        .to_string();
    let loaded = load_buildspec_input(
        &spec_path.display().to_string(),
        Some(&milestone),
        Some(&state.paths),
    )
    .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;

    if loaded.spec.skills.is_empty() {
        return Err(ApiError::BadRequest(
            "character has no skill groups configured in spec.toml".to_string(),
        ));
    }

    let opts = SupportRankOptions {
        milestone: Some(milestone),
        group_index: body.group_index.unwrap_or(1),
        top_n: body.top.unwrap_or(25),
        ..Default::default()
    };

    let mut sup = state
        .supervisor
        .lock()
        .map_err(|_| anyhow::anyhow!("PoB2 supervisor mutex poisoned"))?;
    let db = state
        .db
        .lock()
        .map_err(|_| anyhow::anyhow!("index db mutex poisoned"))?;

    supports_with_supervisor(
        &state.paths,
        &mut sup,
        &db,
        &state.keys,
        &state.milestones,
        loaded.source,
        loaded.format,
        &loaded.spec,
        &opts,
    )
    .map_err(|e| ApiError::BadRequest(format!("{e:#}")))
}

fn sensitivity_sync(
    state: &AppState,
    slug: &str,
    body: SensitivityRequest,
) -> Result<SensitivityServiceReport, ApiError> {
    let (_, profile, spec_path, _) =
        resolve_char_profile_and_spec_path(&state.paths, slug, "planned")?;
    let milestone = body
        .milestone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&profile.current_milestone)
        .to_string();
    let loaded = load_buildspec_input(
        &spec_path.display().to_string(),
        Some(&milestone),
        Some(&state.paths),
    )
    .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;

    let opts = SensitivityOptions {
        milestone: Some(milestone),
        weapon_set: body.weapon_set,
        ..Default::default()
    };

    let mut sup = state
        .supervisor
        .lock()
        .map_err(|_| anyhow::anyhow!("PoB2 supervisor mutex poisoned"))?;

    sensitivity_with_supervisor(
        &state.paths,
        &mut sup,
        &state.keys,
        &state.milestones,
        loaded.source,
        loaded.format,
        &loaded.spec,
        &opts,
    )
    .map_err(|e| ApiError::BadRequest(format!("{e:#}")))
}

fn export_sync(
    state: &AppState,
    slug: &str,
    body: ExportRequest,
) -> Result<ExportUiResponse, ApiError> {
    let (clean_slug, _, spec_path, _) =
        resolve_char_profile_and_spec_path(&state.paths, slug, "planned")?;
    let out_dir = character_dir(&state.paths, &clean_slug)?.join("export");
    let opts = ExportOptions {
        out_dir: Some(out_dir),
        install: body.install,
        create: body.create_dir,
        install_dir: body.install_dir,
        ..Default::default()
    };

    let report = run_export(&state.paths, &spec_path.display().to_string(), &opts)
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;

    let files = report
        .staged_files
        .into_iter()
        .map(|f| f.path)
        .collect();
    let installed_paths = report
        .install
        .map(|inst| {
            inst.installed_files
                .into_iter()
                .map(|r| r.destination_path)
                .collect()
        })
        .unwrap_or_default();

    Ok(ExportUiResponse {
        share_code: report.share_code,
        files,
        installed_paths,
        warnings: report.warnings,
    })
}

fn death_log_sync(
    state: &AppState,
    slug: &str,
    body: DeathLogRequest,
) -> Result<DeathLogReport, ApiError> {
    let (clean_slug, profile, spec_path, _) =
        resolve_char_profile_and_spec_path(&state.paths, slug, "planned")?;
    let damage_type = DeathDamageType::from_str(&body.damage_type)
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    let kind = DeathDamageKind::from_str(&body.kind)
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    if body.source.trim().is_empty() {
        return Err(ApiError::BadRequest("death source must not be empty".to_string()));
    }

    let opts = DeathLogOptions {
        build_input: spec_path.display().to_string(),
        damage_type,
        kind,
        source: body.source,
        area_mods: parse_area_mods(&body.area_mods),
        notes: body.notes,
        profile: Some(profile.guardrail_profile),
        milestone: Some(profile.current_milestone),
        slug: Some(clean_slug.clone()),
        audit_file: None,
        log_file: Some(default_death_log_path(&state.paths, &clean_slug)?),
        no_eval: false,
    };

    let mut sup = state
        .supervisor
        .lock()
        .map_err(|_| anyhow::anyhow!("PoB2 supervisor mutex poisoned"))?;
    let report = record_death_with_supervisor(&state.paths, Some(&mut sup), &opts)
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    Ok(report)
}

#[allow(dead_code)]
fn _config_value_ref(_: &ConfigValue) {}
