use std::fs;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use axum::Json;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use tracing::warn;

use crate::buildspec::buildspec_to_xml;
use crate::character::{
    CharacterProfile, CreateCharacterOptions, UpdateCharacterOptions, character_dir,
    create_character, current_utc_iso8601, get_active_character, list_characters_report,
    live_spec_path, load_character, save_character, set_active_character, store,
    sync_live_spec_profile_fields, update_character, validate_slug,
};
use crate::config::WorkspacePaths;
use crate::copilot::{
    DeathDamageKind, DeathDamageType, DeathLogOptions, DeathLogReport, DeathLogResources,
    ItemEvalOptions, ItemEvalSession, ItemInputSource, QuestRewardCatalog, WorldAreaCatalog,
    append_loot_eval, build_loot_eval_record, default_death_log_path, default_loot_evals_path,
    evaluate_item_with_session, flag_level_requirement, normalize_raw_item_text, parse_area_mods,
    record_death_with_resources,
};
use crate::db::{IndexDb, QueryOptions, QueryResponse, default_db_path, skilltree_data_path};
use crate::eval::UpstreamPins;
use crate::export::ExportIndex;
use crate::guardrails::{
    GuardrailsFile, MilestonesFile, OutputKeyRegistry, StarterGearProfileFile,
};
use crate::logging::LogStore;
use crate::optimizer::{SensitivityServiceReport, SupportsServiceReport};
use crate::pob::{PobSupervisor, WorkerError};
use crate::synergy::{SynergyOptions, SynergyReport, query_synergies_with_act_filter};
use crate::tree::{PassiveGraph, validate_tree_inferred};

#[path = "api_cache.rs"]
mod api_cache;
#[path = "api_milestone.rs"]
pub(crate) mod api_milestone;
#[path = "api_overview.rs"]
mod api_overview;
#[path = "api_pool.rs"]
mod api_pool;
#[path = "api_preview.rs"]
mod api_preview;
#[path = "api_types.rs"]
mod api_types;

pub use self::api_overview::compute_overview_sync;
pub use self::api_pool::ApiError;
pub(crate) use self::api_pool::LoggedApiError;
pub use self::api_types::*;

use self::api_cache::{OverviewCache, PreviewBaselineCache};
pub(crate) use self::api_milestone::{apply_tree_save_payload, resolve_ui_milestone_spec};
use self::api_milestone::{export_sync, resolve_optional_act_filter, save_milestone_tree_spec};
use self::api_pool::{CopilotLogsCache, IndexDbPool, SynergyCacheKey, SynergyResponseCache};
use self::api_preview::{eval_preview_sync, sensitivity_sync, supports_sync};
use super::companion::{BuildAutoInstallEvent, CompanionState};
use super::geometry::TreeGeometryCache;
use super::hot_reload::HotReloadEvent;
use super::server::http_cache::{TreeAssetsState, WebStaticCache, accepts_gzip, etag_matches};
use super::tree_assets::{RawSkilltreeExport, TreeVisualCatalog};

/// Reloadable game data and static index bundle swapped atomically on upstream apply.
pub struct LoadedGameResources {
    pub graph: Arc<PassiveGraph>,
    pub geometry_cache: Arc<TreeGeometryCache>,
    pub keys: Arc<OutputKeyRegistry>,
    pub milestones: Arc<MilestonesFile>,
    pub guardrails: Arc<GuardrailsFile>,
    pub starter_profiles: Arc<StarterGearProfileFile>,
    pub export_index: Arc<ExportIndex>,
    pub world_areas: Arc<WorldAreaCatalog>,
    pub quest_catalog: Arc<QuestRewardCatalog>,
    pub upstream: UpstreamPins,
    pub(crate) db_pool: Arc<IndexDbPool>,
}

impl LoadedGameResources {
    pub fn load(paths: &WorkspacePaths) -> Result<Self> {
        let db_path = default_db_path(paths);
        if !db_path.is_file() {
            bail!(
                "mechanics index not found at {}; run `poe2lab ingest` first",
                db_path.display()
            );
        }
        let data_path = skilltree_data_path(paths);

        let data_bytes = fs::read(&data_path)
            .with_context(|| format!("failed to read passive tree data {}", data_path.display()))?;
        let data_bytes_ref = data_bytes.as_slice();

        let (
            (graph, geometry_cache, db_geom),
            (export_index, world_areas, quest_catalog),
            (upstream, keys, milestones, guardrails, starter_profiles),
        ) = std::thread::scope(|scope| -> Result<_> {
            let export_handle = scope.spawn(|| {
                let db = IndexDb::open_readonly(&db_path)?;
                let exp = ExportIndex::load(&db)?;
                let areas = WorldAreaCatalog::load_from_db(&db)?;
                let quests = QuestRewardCatalog::load_from_db(&db, &areas)?;
                Ok::<_, anyhow::Error>((exp, areas, quests))
            });
            let profiles_handle = scope.spawn(
                || -> Result<(
                    UpstreamPins,
                    OutputKeyRegistry,
                    MilestonesFile,
                    GuardrailsFile,
                    StarterGearProfileFile,
                )> {
                    let lock = paths.load_vendor_lock()?;
                    let upstream = UpstreamPins::from_lock(&lock);
                    let keys = OutputKeyRegistry::load_from_workspace(paths)?;
                    let milestones = MilestonesFile::load_from_workspace(paths)?;
                    let guardrails = GuardrailsFile::load_from_workspace(paths)?;
                    let starter_profiles = StarterGearProfileFile::load_from_workspace(paths)?;
                    Ok((upstream, keys, milestones, guardrails, starter_profiles))
                },
            );
            let raw_visuals_handle = scope.spawn(|| -> Result<RawSkilltreeExport> {
                TreeVisualCatalog::parse_raw(data_bytes_ref)
            });

            let graph = PassiveGraph::from_data_json_bytes(data_bytes_ref).with_context(|| {
                format!("failed to parse passive tree data {}", data_path.display())
            })?;
            let raw_visuals = raw_visuals_handle
                .join()
                .map_err(|_| anyhow::anyhow!("tree visual parser thread panicked"))??;
            let db_geom = IndexDb::open_readonly(&db_path)?;
            let geometry_cache = TreeGeometryCache::load_from_raw(&raw_visuals, &graph, &db_geom)
                .with_context(|| {
                format!(
                    "failed to parse passive tree geometry {}",
                    data_path.display()
                )
            })?;

            let export_res = export_handle
                .join()
                .map_err(|_| anyhow::anyhow!("export index loader thread panicked"))??;
            let profiles_res = profiles_handle
                .join()
                .map_err(|_| anyhow::anyhow!("profile loader thread panicked"))??;
            Ok(((graph, geometry_cache, db_geom), export_res, profiles_res))
        })?;

        milestones.verify_against_db(&db_geom)?;

        Ok(Self {
            graph: Arc::new(graph),
            geometry_cache: Arc::new(geometry_cache),
            keys: Arc::new(keys),
            milestones: Arc::new(milestones),
            guardrails: Arc::new(guardrails),
            starter_profiles: Arc::new(starter_profiles),
            export_index: Arc::new(export_index),
            world_areas: Arc::new(world_areas),
            quest_catalog: Arc::new(quest_catalog),
            upstream,
            db_pool: Arc::new(IndexDbPool::with_initial(db_path, db_geom)),
        })
    }
}

/// Shared thread-safe application state backing the loopback `poe2lab ui` HTTP server (§6.13).
pub struct AppState {
    pub paths: WorkspacePaths,
    pub supervisor: Arc<Mutex<PobSupervisor>>,
    pub boot_timeout: Duration,
    pub request_timeout: Duration,
    pub companion: Arc<CompanionState>,
    pub log_store: Arc<LogStore>,
    pub(crate) tree_assets: Arc<TreeAssetsState>,
    pub(crate) game_assets: Arc<TreeAssetsState>,
    pub(crate) web_cache: Arc<WebStaticCache>,
    pub(crate) builds_gate: Arc<super::hot_reload::HotReloadBuildsGate>,
    resources: Arc<RwLock<Arc<LoadedGameResources>>>,
    overview_cache: Arc<OverviewCache>,
    preview_cache: Arc<PreviewBaselineCache>,
    synergy_cache: Arc<SynergyResponseCache>,
    copilot_logs_cache: Arc<CopilotLogsCache>,
    pub(crate) item_eval_session: Arc<Mutex<ItemEvalSession>>,
}

impl AppState {
    /// Load all static indexes in parallel and boot one persistent [`PobSupervisor`]
    /// in the background for the UI server.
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
        let supervisor =
            PobSupervisor::spawn_background(paths.clone(), boot_timeout, request_timeout);

        let resources = match LoadedGameResources::load(&paths) {
            Ok(loaded) => loaded,
            Err(err) => {
                let _ = supervisor.shutdown();
                return Err(err);
            }
        };

        let mut item_eval_session = ItemEvalSession::new();
        item_eval_session
            .set_shared_metadata(resources.upstream.clone(), (*resources.keys).clone());
        let tree_assets = Arc::new(TreeAssetsState::new(paths.skilltree_dir().join("assets")));
        let game_assets = Arc::new(TreeAssetsState::new(
            crate::ingest::default_game_assets_dir(&paths),
        ));
        let web_cache = Arc::new(WebStaticCache::new(paths.web_dir()));
        let builds_gate = Arc::new(super::hot_reload::HotReloadBuildsGate::new(
            paths.builds_dir(),
        ));
        Ok(Self {
            paths,
            supervisor: Arc::new(Mutex::new(supervisor)),
            boot_timeout,
            request_timeout,
            companion: Arc::new(CompanionState::new(&resources.upstream)),
            log_store: super::diagnostics::default_ui_log_store(),
            tree_assets,
            game_assets,
            web_cache,
            builds_gate,
            resources: Arc::new(RwLock::new(Arc::new(resources))),
            overview_cache: Arc::new(OverviewCache::new()),
            preview_cache: Arc::new(PreviewBaselineCache::new()),
            synergy_cache: Arc::new(SynergyResponseCache::new()),
            copilot_logs_cache: Arc::new(CopilotLogsCache::new()),
            item_eval_session: Arc::new(Mutex::new(item_eval_session)),
        })
    }

    pub fn resources(&self) -> Arc<LoadedGameResources> {
        self.resources
            .read()
            .map(|guard| Arc::clone(&guard))
            .unwrap_or_else(|poisoned| Arc::clone(&poisoned.into_inner()))
    }

    pub fn invalidate_overview_cache_slug(&self, slug: &str) {
        self.overview_cache.invalidate_slug(slug);
    }

    pub fn invalidate_character_caches(&self, slug: &str) {
        self.overview_cache.invalidate_slug(slug);
        self.preview_cache.clear();
        if let Ok(mut session) = self.item_eval_session.lock() {
            session.invalidate_cached_build();
        }
    }

    pub(crate) fn clear_preview_and_logs_caches(&self) {
        self.preview_cache.clear();
        self.copilot_logs_cache.clear();
    }

    pub(crate) fn clear_asset_and_query_caches(&self) {
        self.overview_cache.clear();
        self.preview_cache.clear();
        self.synergy_cache.clear();
        self.copilot_logs_cache.clear();
        self.tree_assets.clear();
        self.game_assets.clear();
        self.web_cache.clear();
    }

    pub(crate) fn reload_static_resources(&self) -> Result<()> {
        let fresh = LoadedGameResources::load(&self.paths)?;
        let mut guard = self
            .resources
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Arc::new(fresh);
        Ok(())
    }

    /// Hot-reload `data/poe2.db`, passive tree graph/geometry, profiles, caches, and `PobSupervisor`
    /// after `scripts/bump-upstream.sh --apply` updates pinned upstream commits.
    pub fn reload_after_upstream_apply(&self) -> Result<UpstreamPins> {
        let fresh = LoadedGameResources::load(&self.paths)?;
        let new_pins = fresh.upstream.clone();
        let new_keys = (*fresh.keys).clone();
        {
            let mut guard = self
                .resources
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *guard = Arc::new(fresh);
        }
        self.clear_asset_and_query_caches();
        if let Ok(mut session) = self.item_eval_session.lock() {
            let mut fresh_session = ItemEvalSession::new();
            fresh_session.set_shared_metadata(new_pins.clone(), new_keys);
            *session = fresh_session;
        }
        let old_sup = {
            let mut sup_guard = self
                .supervisor
                .lock()
                .map_err(|_| anyhow::anyhow!("PoB2 supervisor mutex poisoned"))?;
            let replacement = PobSupervisor::spawn_background(
                self.paths.clone(),
                self.boot_timeout,
                self.request_timeout,
            );
            std::mem::replace(&mut *sup_guard, replacement)
        };
        let _ = old_sup.shutdown();
        self.companion.upstream().set_current_pins(&new_pins);
        let rev = self.companion.bump_asset_rev();
        self.companion.broadcast_json(
            "hot_reload",
            &HotReloadEvent {
                kind: "assets".to_string(),
                rev,
                boot_id: self.companion.boot_id().to_string(),
                slug: None,
                paths: vec!["upstream".to_string()],
            },
        );
        Ok(new_pins)
    }
}

pub async fn get_health(
    State(state): State<Arc<AppState>>,
) -> Result<Json<HealthResponse>, ApiError> {
    let state_cloned = Arc::clone(&state);
    let resp = tokio::task::spawn_blocking(move || -> Result<HealthResponse, ApiError> {
        let active_character = get_active_character(&state_cloned.paths)?;
        let res = state_cloned.resources();
        Ok(HealthResponse {
            ok: true,
            pob2_rev: res.upstream.pob2_rev.clone(),
            skilltree_rev: res.upstream.skilltree_rev.clone(),
            active_character,
            server_version: env!("CARGO_PKG_VERSION").to_string(),
            boot_id: state_cloned.companion.boot_id().to_string(),
            asset_rev: state_cloned.companion.asset_rev(),
        })
    })
    .await
    .map_err(|e| ApiError::Internal(anyhow::anyhow!("health task failed: {e}")))??;
    Ok(Json(resp))
}

pub async fn get_characters(
    State(state): State<Arc<AppState>>,
) -> Result<Json<CharactersListResponse>, ApiError> {
    let state_cloned = Arc::clone(&state);
    let resp = tokio::task::spawn_blocking(move || -> Result<CharactersListResponse, ApiError> {
        let report = list_characters_report(&state_cloned.paths, false)?;
        Ok(CharactersListResponse {
            active_slug: report.active_slug,
            characters: report.characters,
        })
    })
    .await
    .map_err(|e| ApiError::Internal(anyhow::anyhow!("characters task failed: {e}")))??;
    Ok(Json(resp))
}

pub async fn post_character(
    State(state): State<Arc<AppState>>,
    Json(body): Json<CreateCharacterRequest>,
) -> Result<(StatusCode, Json<CharacterProfile>), ApiError> {
    let state_cloned = Arc::clone(&state);
    let created = tokio::task::spawn_blocking(move || -> Result<CharacterProfile, ApiError> {
        let clean_slug =
            validate_slug(body.slug.trim()).map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
        if character_dir(&state_cloned.paths, &clean_slug)?.exists() {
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
        let _guard = state_cloned.builds_gate.begin_internal_write();
        let created = create_character(&state_cloned.paths, opts)
            .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
        state_cloned.overview_cache.invalidate_slug(&created.slug);
        Ok(created)
    })
    .await
    .map_err(|e| ApiError::Internal(anyhow::anyhow!("create character task failed: {e}")))??;
    Ok((StatusCode::CREATED, Json(created)))
}

pub async fn post_active_character(
    State(state): State<Arc<AppState>>,
    Json(body): Json<SetActiveRequest>,
) -> Result<Json<SetActiveResponse>, ApiError> {
    let state_cloned = Arc::clone(&state);
    let resp = tokio::task::spawn_blocking(move || -> Result<SetActiveResponse, ApiError> {
        let slug =
            validate_slug(body.slug.trim()).map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
        if !character_dir(&state_cloned.paths, &slug)?
            .join("character.toml")
            .is_file()
        {
            return Err(ApiError::NotFound(format!("character '{slug}' not found")));
        }
        let _guard = state_cloned.builds_gate.begin_internal_write();
        let profile = set_active_character(&state_cloned.paths, &slug)
            .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
        Ok(SetActiveResponse {
            active_slug: slug,
            character: profile,
        })
    })
    .await
    .map_err(|e| ApiError::Internal(anyhow::anyhow!("set active character task failed: {e}")))??;
    Ok(Json(resp))
}

pub async fn patch_character(
    State(state): State<Arc<AppState>>,
    AxumPath(slug): AxumPath<String>,
    Json(body): Json<PatchCharacterRequest>,
) -> Result<Json<CharacterProfile>, ApiError> {
    let state_cloned = Arc::clone(&state);
    let updated = tokio::task::spawn_blocking(move || -> Result<CharacterProfile, ApiError> {
        let clean_slug =
            validate_slug(slug.trim()).map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
        if !character_dir(&state_cloned.paths, &clean_slug)?
            .join("character.toml")
            .is_file()
        {
            return Err(ApiError::NotFound(format!(
                "character '{clean_slug}' not found"
            )));
        }

        let non_empty = |raw: String| {
            let t = raw.trim();
            (!t.is_empty()).then(|| t.to_string())
        };
        let sync_level = body.current_level;
        let sync_asc_flag = body.ascendancy.is_some();
        let sync_ms = body.current_milestone.clone();
        let opts = UpdateCharacterOptions {
            display_name: body.display_name,
            in_game_name: body.in_game_name.map(non_empty),
            ascendancy: body.ascendancy.map(non_empty),
            league: body.league,
            current_level: body.current_level,
            current_milestone: body.current_milestone,
            guardrail_profile: body.guardrail_profile,
            active_spec: body.active_spec,
            tags: body.tags,
            notes: body.notes.map(non_empty),
        };
        let _guard = state_cloned.builds_gate.begin_internal_write();
        let updated = update_character(&state_cloned.paths, &clean_slug, opts)
            .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
        let asc_arg = sync_asc_flag.then_some(updated.ascendancy.as_deref());
        let _ = sync_live_spec_profile_fields(
            &state_cloned.paths,
            &clean_slug,
            sync_level,
            asc_arg,
            sync_ms.as_deref(),
        );
        state_cloned.invalidate_character_caches(&clean_slug);
        Ok(updated)
    })
    .await
    .map_err(|e| ApiError::Internal(anyhow::anyhow!("patch character task failed: {e}")))??;
    Ok(Json(updated))
}

pub async fn get_tree_geometry(
    State(state): State<Arc<AppState>>,
    Query(query): Query<GeometryQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let explicit_class = query
        .class
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let fast_hit = if let Some(ref cls) = explicit_class {
        let res = state.resources();
        res.geometry_cache
            .get_encoded_if_cached(&res.graph, cls, query.ascendancy.as_deref())
            .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?
    } else {
        None
    };

    let (raw_bytes, gz_bytes, etag) = if let Some(hit) = fast_hit {
        hit
    } else {
        let state_cloned = Arc::clone(&state);
        tokio::task::spawn_blocking(move || {
            let (class_name, asc_opt) = match explicit_class {
                Some(cls) => (cls, query.ascendancy),
                None => {
                    if let Some(active) = get_active_character(&state_cloned.paths)? {
                        let prof = load_character(&state_cloned.paths, &active)?;
                        (prof.class, query.ascendancy.or(prof.ascendancy))
                    } else {
                        ("Witch".to_string(), query.ascendancy)
                    }
                }
            };

            let res = state_cloned.resources();
            let (_, raw, gz, etag) = res
                .geometry_cache
                .get_or_build_encoded(&res.graph, &class_name, asc_opt.as_deref())
                .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
            Ok::<_, ApiError>((raw, gz, etag))
        })
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("geometry task failed: {e}")))??
    };

    let cache_ctrl = HeaderValue::from_static("no-cache");
    let vary = HeaderValue::from_static("Accept-Encoding");
    let etag_val = HeaderValue::from_str(&etag).ok();

    if etag_matches(&headers, &etag) {
        let mut res = StatusCode::NOT_MODIFIED.into_response();
        res.headers_mut().insert(header::CACHE_CONTROL, cache_ctrl);
        res.headers_mut().insert(header::VARY, vary);
        if let Some(v) = etag_val {
            res.headers_mut().insert(header::ETAG, v);
        }
        return Ok(res);
    }

    let use_gzip = accepts_gzip(&headers);
    let body = if use_gzip { gz_bytes } else { raw_bytes };
    let mut res = (StatusCode::OK, body).into_response();
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    res.headers_mut().insert(header::CACHE_CONTROL, cache_ctrl);
    res.headers_mut().insert(header::VARY, vary);
    if let Some(v) = etag_val {
        res.headers_mut().insert(header::ETAG, v);
    }
    if use_gzip {
        res.headers_mut()
            .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    }
    Ok(res)
}

pub async fn get_overview(
    State(state): State<Arc<AppState>>,
    AxumPath(slug): AxumPath<String>,
    Query(query): Query<OverviewQuery>,
) -> Result<Json<OverviewResponse>, ApiError> {
    let state_cloned = Arc::clone(&state);
    let resp = tokio::task::spawn_blocking(move || {
        let spec_src = query.spec.as_deref().unwrap_or("planned");
        compute_overview_sync(&state_cloned, &slug, spec_src, query.milestone.as_deref())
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
        return Err(ApiError::BadRequest(
            "query param `q` must not be empty".to_string(),
        ));
    }
    let kind = query
        .kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let limit = query.limit.unwrap_or(20).clamp(1, 100);
    let res = state.resources();
    let act_filter = resolve_optional_act_filter(&res, query.milestone.as_deref())?;
    let pool = Arc::clone(&res.db_pool);
    let resp = tokio::task::spawn_blocking(move || {
        let db = pool.checkout()?;
        db.query_with_act_filter(
            &q_trimmed,
            &QueryOptions {
                kind,
                scope: None,
                limit,
            },
            act_filter.as_ref(),
        )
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
    let mechanic = query
        .mechanic
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let include_unverified = query.include_unverified.unwrap_or(false);
    let limit = query.limit.unwrap_or(20).clamp(1, 100);
    let milestone_norm = query
        .milestone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let cache_key = SynergyCacheKey {
        mechanic: mechanic.clone(),
        include_unverified,
        limit,
        milestone: milestone_norm.clone(),
    };
    if let Some(hit) = state.synergy_cache.get(&cache_key) {
        return Ok(Json((*hit).clone()));
    }
    let opts = SynergyOptions {
        mechanic,
        include_unverified,
        limit,
    };
    let res = state.resources();
    let act_filter = resolve_optional_act_filter(&res, milestone_norm.as_deref())?;
    let pool = Arc::clone(&res.db_pool);
    let resp = tokio::task::spawn_blocking(move || {
        let db = pool.checkout()?;
        query_synergies_with_act_filter(&db, &opts, act_filter.as_ref())
    })
    .await
    .map_err(|e| ApiError::Internal(anyhow::anyhow!("synergy task failed: {e}")))?
    .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    state
        .synergy_cache
        .insert(cache_key, Arc::new(resp.clone()));
    Ok(Json(resp))
}

pub(crate) fn resolve_char_profile_and_spec_path(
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

pub(crate) fn lock_ready_supervisor(
    state: &AppState,
) -> Result<MutexGuard<'_, PobSupervisor>, ApiError> {
    let mut sup = state
        .supervisor
        .lock()
        .map_err(|_| anyhow::anyhow!("PoB2 supervisor mutex poisoned"))?;
    sup.ensure_ready()
        .map_err(|e| anyhow::anyhow!("failed to boot persistent PoB2 worker: {e}"))?;
    Ok(sup)
}

pub(crate) fn api_error_message(err: &ApiError) -> String {
    match err {
        ApiError::BadRequest(msg)
        | ApiError::NotFound(msg)
        | ApiError::Conflict(msg)
        | ApiError::TreeIllegal { message: msg, .. } => msg.clone(),
        ApiError::Internal(e) => format!("{e:#}"),
    }
}

fn save_tree_sync(
    state: &AppState,
    slug: &str,
    body: TreeSaveRequest,
) -> Result<OverviewResponse, ApiError> {
    let should_auto_install = body.auto_install || state.companion.auto_install_build();
    if body
        .spec_source
        .as_deref()
        .is_some_and(|s| s.trim().eq_ignore_ascii_case("live"))
    {
        return Err(ApiError::BadRequest(
            "cannot save passive tree edits while viewing live.toml; switch to Planned spec"
                .to_string(),
        ));
    }
    let (clean_slug, mut profile, spec_path, _) =
        resolve_char_profile_and_spec_path(&state.paths, slug, "planned")?;
    let effective_milestone = body
        .milestone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&profile.current_milestone)
        .to_string();
    let res = state.resources();
    let ms_profile = res
        .milestones
        .get(&effective_milestone)
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    let milestone_ctx = ms_profile.to_milestone_context();

    let resolved = resolve_ui_milestone_spec(
        &state.paths,
        &res,
        &profile,
        &spec_path,
        "planned",
        &effective_milestone,
    )?;
    let mut candidate_spec = resolved.spec;
    apply_tree_save_payload(&mut candidate_spec, body)?;

    let (_, validation) =
        validate_tree_inferred(&res.graph, &candidate_spec, &milestone_ctx, false);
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

    let xml = buildspec_to_xml(&candidate_spec, &milestone_ctx)
        .context("failed to render XML for saved passive tree")?;
    {
        let mut sup = lock_ready_supervisor(state)?;
        sup.ensure_loaded_xml(&xml).map_err(|e| match e {
            WorkerError::AppliedStateMismatch { report, .. } => ApiError::BadRequest(format!(
                "PoB2 engine rejected saved passive tree: {}",
                report.mismatch_summary()
            )),
            other => ApiError::Internal(anyhow::anyhow!(
                "PoB2 worker failed validating saved tree: {other}"
            )),
        })?;
    }

    {
        let _guard = state.builds_gate.begin_internal_write();
        save_milestone_tree_spec(
            &spec_path,
            &effective_milestone,
            resolved.is_target_milestone,
            ms_profile,
            &candidate_spec,
        )?;
        profile.updated_at = current_utc_iso8601();
        save_character(&state.paths, &profile)?;
    }
    state.invalidate_character_caches(&clean_slug);

    if should_auto_install {
        let auto_req = ExportRequest {
            install: true,
            create_dir: true,
            install_dir: None,
            milestone: None,
        };
        let event = match export_sync(state, &clean_slug, auto_req) {
            Ok(exp) => BuildAutoInstallEvent {
                slug: clean_slug.clone(),
                ok: true,
                installed_paths: exp.installed_paths,
                error: None,
            },
            Err(err) => {
                let msg = api_error_message(&err);
                warn!(slug = %clean_slug, error = %msg, "auto-install .build after tree save failed");
                BuildAutoInstallEvent {
                    slug: clean_slug.clone(),
                    ok: false,
                    installed_paths: Vec::new(),
                    error: Some(msg),
                }
            }
        };
        state.companion.record_auto_install(event);
    }

    compute_overview_sync(state, &clean_slug, "planned", Some(&effective_milestone))
}

fn item_eval_sync(
    state: &AppState,
    slug: &str,
    body: ItemEvalRequest,
) -> Result<ItemEvalUiResponse, ApiError> {
    evaluate_and_record_item_sync(
        state,
        slug,
        &body.raw_text,
        body.slot.as_deref(),
        body.milestone.as_deref(),
        body.spec_source.as_deref(),
    )
}

pub(crate) fn evaluate_and_record_item_sync(
    state: &AppState,
    slug: &str,
    raw_text: &str,
    slot: Option<&str>,
    milestone_override: Option<&str>,
    spec_source_override: Option<&str>,
) -> Result<ItemEvalUiResponse, ApiError> {
    let (clean_slug, profile, planned_spec_path, _) =
        resolve_char_profile_and_spec_path(&state.paths, slug, "planned")?;
    let effective_milestone = milestone_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&profile.current_milestone)
        .to_string();
    let use_planned = spec_source_override
        .map(str::trim)
        .is_some_and(|s| s.eq_ignore_ascii_case("planned"));

    let (build_input, eval_level) = if use_planned {
        let res = state.resources();
        let resolved = resolve_ui_milestone_spec(
            &state.paths,
            &res,
            &profile,
            &planned_spec_path,
            "planned",
            &effective_milestone,
        )?;
        let xml = buildspec_to_xml(&resolved.spec, &resolved.milestone_context)
            .context("failed to render Act Split XML for item-eval")?;
        (xml, resolved.spec.character.level)
    } else {
        let target_path = live_spec_path(&state.paths, &profile)?;
        (target_path.display().to_string(), profile.current_level)
    };

    let normalized =
        normalize_raw_item_text(raw_text).map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    let opts = ItemEvalOptions {
        slot: slot
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
        milestone: Some(effective_milestone),
    };

    let mut report = {
        let mut sup = lock_ready_supervisor(state)?;
        let mut session = state
            .item_eval_session
            .lock()
            .map_err(|_| ApiError::Internal(anyhow::anyhow!("item_eval_session mutex poisoned")))?;
        evaluate_item_with_session(
            &state.paths,
            &mut sup,
            &mut session,
            &build_input,
            &normalized,
            ItemInputSource::Inline,
            &opts,
        )
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?
    };
    flag_level_requirement(&mut report, eval_level);

    let loot_path = default_loot_evals_path(&state.paths, &clean_slug)?;
    let existing_count = store::count_jsonl_records(&loot_path);
    let record_id = format!("loot-{:04}", existing_count + 1);
    let record = build_loot_eval_record(record_id, normalized, report.clone());
    {
        let _guard = state.builds_gate.begin_internal_write();
        append_loot_eval(&state.paths, &clean_slug, &record)?;
    }

    Ok(ItemEvalUiResponse {
        verdict: record.verdict,
        report,
        record,
    })
}

fn death_log_sync(
    state: &AppState,
    slug: &str,
    body: DeathLogRequest,
) -> Result<DeathLogReport, ApiError> {
    let (clean_slug, profile, planned_spec_path, _) =
        resolve_char_profile_and_spec_path(&state.paths, slug, "planned")?;
    let effective_milestone = body
        .milestone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&profile.current_milestone)
        .to_string();
    let damage_type = DeathDamageType::from_str(&body.damage_type)
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    let kind = DeathDamageKind::from_str(&body.kind)
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    if body.source.trim().is_empty() {
        return Err(ApiError::BadRequest(
            "death source must not be empty".to_string(),
        ));
    }
    let res = state.resources();
    let use_planned = body
        .spec_source
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| s.eq_ignore_ascii_case("planned"));
    let build_input = if use_planned {
        let resolved = resolve_ui_milestone_spec(
            &state.paths,
            &res,
            &profile,
            &planned_spec_path,
            "planned",
            &effective_milestone,
        )?;
        buildspec_to_xml(&resolved.spec, &resolved.milestone_context)
            .context("failed to render Act Split XML for death-log")?
    } else {
        live_spec_path(&state.paths, &profile)?
            .display()
            .to_string()
    };
    let opts = DeathLogOptions {
        build_input,
        damage_type,
        kind,
        source: body.source,
        area_mods: parse_area_mods(&body.area_mods),
        notes: body.notes,
        profile: Some(profile.guardrail_profile),
        milestone: Some(effective_milestone),
        slug: Some(clean_slug.clone()),
        audit_file: None,
        log_file: Some(default_death_log_path(&state.paths, &clean_slug)?),
        no_eval: false,
    };
    let report = {
        let db = res.db_pool.checkout()?;
        let resources = DeathLogResources {
            graph: Some(&res.graph),
            db: Some(&db),
            keys: Some(&res.keys),
            guardrails: Some(&res.guardrails),
        };
        let mut sup = lock_ready_supervisor(state)?;
        let _guard = state.builds_gate.begin_internal_write();
        record_death_with_resources(&state.paths, Some(&mut sup), &opts, &resources)
            .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?
    };
    Ok(report)
}
