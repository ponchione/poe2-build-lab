use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use axum::Json;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use tracing::warn;

use crate::buildspec::{BuildSpec, buildspec_to_xml, load_buildspec_input};
use crate::character::{
    CharacterProfile, CreateCharacterOptions, UpdateCharacterOptions, character_dir,
    create_character, current_utc_iso8601, diff_passive_trees, get_active_character,
    list_characters, load_character, save_character, set_active_character, store, update_character,
    validate_slug,
};
use crate::config::WorkspacePaths;
use crate::copilot::{
    DeathDamageKind, DeathDamageType, DeathLogEntry, DeathLogOptions, DeathLogReport,
    DeathLogResources, ItemEvalOptions, ItemEvalSession, ItemInputSource, LootEvalRecord,
    append_loot_eval, build_loot_eval_record, default_death_log_path, default_loot_evals_path,
    evaluate_item_with_session, load_loot_evals, normalize_raw_item_text, parse_area_mods,
    read_death_entries, record_death_with_resources,
};
use crate::db::{IndexDb, QueryOptions, QueryResponse, default_db_path, skilltree_data_path};
use crate::eval::{EvalOptions, UpstreamPins, evaluate_loaded_with_supervisor};
use crate::export::{
    ExportIndex, ExportOptions, ExportResources, resolve_milestones_to_stage,
    run_export_with_resources,
};
use crate::guardrails::{
    AuditContext, AuditOptions, GuardrailsFile, MilestonesFile, OutputKeyRegistry,
    StarterGearProfileFile, audit_spec_with_eval_and_context, derive_milestone_tree_only,
    has_sibling_milestone_override, primary_skill_group_for_ws,
};
use crate::logging::LogStore;
use crate::optimizer::{
    SensitivityOptions, SensitivityServiceReport, SupportRankOptions, SupportsServiceReport,
    sensitivity_with_supervisor, supports_with_supervisor,
};
use crate::pob::{
    DeltaNodeAdd, DeltaOverride, DeltaRequestOptions, OutputScalar, PassiveCoverage, PobSupervisor,
    WorkerError,
};
use crate::synergy::{SynergyOptions, SynergyReport, query_synergies};
use crate::tree::{PassiveGraph, validate_tree_inferred};

#[path = "api_cache.rs"]
mod api_cache;
#[path = "api_pool.rs"]
mod api_pool;
#[path = "api_types.rs"]
mod api_types;

pub use self::api_types::*;

use self::api_cache::{
    CachedOverviewCore, CachedPreviewBaseline, EVAL_PREVIEW_OUTPUT_KEYS, OverviewCache,
    OverviewCacheKey, PreviewBaselineCache, PreviewBaselineKey, PreviewMetrics,
};
use self::api_pool::{IndexDbPool, file_sig, sibling_overrides_sig};
use super::companion::{BuildAutoInstallEvent, CompanionState};
use super::geometry::TreeGeometryCache;
use super::server::http_cache::{accepts_gzip, etag_matches, fnv1a_64};

/// Reloadable game data and static index bundle swapped atomically on upstream apply.
pub struct LoadedGameResources {
    pub graph: Arc<PassiveGraph>,
    pub geometry_cache: Arc<TreeGeometryCache>,
    pub keys: Arc<OutputKeyRegistry>,
    pub milestones: Arc<MilestonesFile>,
    pub guardrails: Arc<GuardrailsFile>,
    pub starter_profiles: Arc<StarterGearProfileFile>,
    pub export_index: Arc<ExportIndex>,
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

        let (
            (graph, geometry_cache, db_geom),
            export_index,
            (upstream, keys, milestones, guardrails, starter_profiles),
        ) = std::thread::scope(|scope| -> Result<_> {
            let export_handle = scope.spawn(|| -> Result<ExportIndex> {
                let db = IndexDb::open_readonly(&db_path)?;
                ExportIndex::load(&db)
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

            let data_bytes = fs::read(&data_path).with_context(|| {
                format!("failed to read passive tree data {}", data_path.display())
            })?;
            let graph = PassiveGraph::from_data_json_bytes(&data_bytes).with_context(|| {
                format!("failed to parse passive tree data {}", data_path.display())
            })?;
            let db_geom = IndexDb::open_readonly(&db_path)?;
            let geometry_cache =
                TreeGeometryCache::load_from_data_json_bytes(&data_bytes, &graph, &db_geom)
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
    resources: Arc<RwLock<Arc<LoadedGameResources>>>,
    overview_cache: Arc<OverviewCache>,
    preview_cache: Arc<PreviewBaselineCache>,
    item_eval_session: Arc<Mutex<ItemEvalSession>>,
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
        Ok(Self {
            paths,
            supervisor: Arc::new(Mutex::new(supervisor)),
            boot_timeout,
            request_timeout,
            companion: Arc::new(CompanionState::new(&resources.upstream)),
            log_store: super::diagnostics::default_ui_log_store(),
            resources: Arc::new(RwLock::new(Arc::new(resources))),
            overview_cache: Arc::new(OverviewCache::new()),
            preview_cache: Arc::new(PreviewBaselineCache::new()),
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
        self.overview_cache.clear();
        self.preview_cache.clear();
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
        let active_slug = get_active_character(&state_cloned.paths)?;
        let characters = list_characters(&state_cloned.paths, false)?;
        Ok(CharactersListResponse {
            active_slug,
            characters,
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

        let opts = UpdateCharacterOptions {
            display_name: body.display_name,
            in_game_name: body.in_game_name.map(|raw| {
                let t = raw.trim().to_string();
                if t.is_empty() { None } else { Some(t) }
            }),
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
        let updated = update_character(&state_cloned.paths, &clean_slug, opts)
            .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
        state_cloned.overview_cache.invalidate_slug(&clean_slug);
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
    let state_cloned = Arc::clone(&state);
    let (raw_bytes, gz_bytes, etag) = tokio::task::spawn_blocking(move || {
        let (class_name, asc_opt) = match query
            .class
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(cls) => (cls.to_string(), query.ascendancy),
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
    .map_err(|e| ApiError::Internal(anyhow::anyhow!("geometry task failed: {e}")))??;

    let cache_ctrl = HeaderValue::from_static("public, max-age=86400");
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
    let pool = Arc::clone(&state.resources().db_pool);
    let resp = tokio::task::spawn_blocking(move || {
        let db = pool.checkout()?;
        db.query(
            &q_trimmed,
            &QueryOptions {
                kind,
                scope: None,
                limit,
            },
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
    let pool = Arc::clone(&state.resources().db_pool);
    let resp = tokio::task::spawn_blocking(move || {
        let db = pool.checkout()?;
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

fn read_recent_copilot_logs(
    paths: &WorkspacePaths,
    clean_slug: &str,
) -> Result<(Vec<DeathLogEntry>, Vec<LootEvalRecord>)> {
    let mut deaths = read_death_entries(&default_death_log_path(paths, clean_slug)?)?;
    deaths.reverse();
    let mut loot_evals = load_loot_evals(paths, clean_slug)?;
    loot_evals.reverse();
    Ok((deaths, loot_evals))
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
    let res = state.resources();
    res.milestones
        .get(&effective_milestone)
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;

    let char_dir = character_dir(&state.paths, &clean_slug)?;
    let cache_key = OverviewCacheKey {
        slug: clean_slug.clone(),
        spec_source: norm_source.clone(),
        effective_milestone: effective_milestone.clone(),
        guardrail_profile: profile.guardrail_profile.clone(),
        planned_spec_sig: file_sig(&char_dir.join("spec.toml")),
        live_spec_sig: file_sig(&char_dir.join("live.toml")),
        sibling_override_sig: sibling_overrides_sig(&char_dir),
        character_toml_sig: file_sig(&char_dir.join("character.toml")),
    };

    if let Some(cached) = state.overview_cache.get(&cache_key) {
        let (deaths, loot_evals) = read_recent_copilot_logs(&state.paths, &clean_slug)?;
        return Ok(OverviewResponse {
            character: profile,
            spec_source: norm_source,
            milestone: effective_milestone,
            spec: cached.spec,
            tree_state: cached.tree_state,
            live_tree_diff: cached.live_tree_diff,
            staged_milestones: cached.staged_milestones,
            eval: cached.eval,
            audit: cached.audit,
            deaths,
            loot_evals,
        });
    }

    let spec_path_str = spec_path.display().to_string();
    let loaded = load_buildspec_input(
        &spec_path_str,
        Some(&effective_milestone),
        Some(&state.paths),
    )
    .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;

    let (audit_report, eval_outputs, eval_warnings, eval_passive_cov) = {
        let mut sup = lock_ready_supervisor(state)?;

        let audit_opts = AuditOptions {
            profile: Some(profile.guardrail_profile.clone()),
            milestone: Some(effective_milestone.clone()),
            strict_ws_pool: true,
            skip_starter_gear: false,
        };
        let audit_ctx = AuditContext {
            upstream: Some(&res.upstream),
            export_index: Some(&res.export_index),
            skip_milestone_db_verify: true,
        };
        let audit_with_eval = {
            let db = res.db_pool.checkout()?;
            match audit_spec_with_eval_and_context(
                &state.paths,
                &mut sup,
                &res.graph,
                &db,
                &res.keys,
                &res.milestones,
                &res.guardrails,
                &res.starter_profiles,
                loaded.source.clone(),
                loaded.format,
                &loaded.spec,
                &audit_opts,
                audit_ctx,
            ) {
                Ok(out) => Some(out),
                Err(err) => {
                    warn!(slug = %clean_slug, error = %err, "audit failed while building UI overview");
                    None
                }
            }
        };

        let primary_ws = loaded.spec.character.weapon_set.clamp(1, 3);
        let primary_group = primary_skill_group_for_ws(&loaded.spec, primary_ws);
        let (audit_opt, reused_eval) = match audit_with_eval {
            Some(out) => {
                let can_reuse = out.headline_spec.as_ref() == Some(&loaded.spec)
                    && out.primary_eval.as_ref().is_some_and(|ev| {
                        ev.weapon_set == primary_ws && ev.main_socket_group == primary_group
                    });
                let reused = if can_reuse { out.primary_eval } else { None };
                (Some(out.report), reused)
            }
            None => (None, None),
        };

        let (outputs, warnings, passive_cov) = if let Some(ev) = reused_eval {
            (ev.outputs, ev.warnings, ev.coverage.passives)
        } else {
            let eval_opts = EvalOptions {
                milestone: Some(effective_milestone.clone()),
                weapon_set: Some(primary_ws),
                main_socket_group: Some(primary_group),
            };
            let eval_report =
                evaluate_loaded_with_supervisor(&mut sup, &loaded, &res.upstream, &eval_opts)
                    .with_context(|| {
                        format!("failed to evaluate '{clean_slug}' for overview ({norm_source})")
                    })?;
            (
                eval_report.outputs,
                eval_report.warnings,
                eval_report.coverage.passives,
            )
        };

        (audit_opt, outputs, warnings, passive_cov)
    };

    let spec = loaded.spec;
    let staged_milestones = build_staged_milestones_sync(&res, &spec, &spec_path, &profile)?;
    let tree_state = build_overview_tree_state(&res.graph, &spec, &eval_passive_cov);
    let live_tree_diff = compute_live_tree_diff(
        &char_dir,
        &res.graph,
        &norm_source,
        &spec_path,
        &effective_milestone,
        &spec,
    )?;

    let headline = build_headline_stats(&eval_outputs);
    let eval = OverviewEvalBlock {
        headline,
        raw_outputs: eval_outputs,
        warnings: eval_warnings,
    };

    let core = CachedOverviewCore {
        spec,
        tree_state,
        live_tree_diff,
        staged_milestones,
        eval,
        audit: audit_report,
    };
    state.overview_cache.insert(cache_key, core.clone());

    let (deaths, loot_evals) = read_recent_copilot_logs(&state.paths, &clean_slug)?;

    Ok(OverviewResponse {
        character: profile,
        spec_source: norm_source,
        milestone: effective_milestone,
        spec: core.spec,
        tree_state: core.tree_state,
        live_tree_diff: core.live_tree_diff,
        staged_milestones: core.staged_milestones,
        eval: core.eval,
        audit: core.audit,
        deaths,
        loot_evals,
    })
}

fn build_staged_milestones_sync(
    res: &LoadedGameResources,
    spec: &BuildSpec,
    spec_path: &Path,
    profile: &CharacterProfile,
) -> Result<Vec<StagedMilestoneView>> {
    let target_milestone = if spec.meta.milestone.trim().is_empty() {
        profile.current_milestone.as_str()
    } else {
        spec.meta.milestone.trim()
    };
    let milestone_names = resolve_milestones_to_stage(&res.milestones, target_milestone, None)?;

    let mut staged = Vec::with_capacity(milestone_names.len());
    for (idx, ms_name) in milestone_names.iter().enumerate() {
        let ms_profile = res.milestones.get(ms_name)?;
        let derived =
            derive_milestone_tree_only(spec, Some(spec_path), ms_profile, &res.graph, false, idx)?;
        let (set0, ascendancy) = split_set0_and_ascendancy(&res.graph, &derived.spec);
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
    passive_cov: &[PassiveCoverage],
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
    for cov in passive_cov {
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
    char_dir: &Path,
    graph: &PassiveGraph,
    loaded_source: &str,
    loaded_spec_path: &Path,
    effective_milestone: &str,
    loaded_spec: &BuildSpec,
) -> Result<Option<LiveTreeDiffResponse>> {
    let planned_path = char_dir.join("spec.toml");
    let live_path = char_dir.join("live.toml");
    if !planned_path.is_file() || !live_path.is_file() {
        return Ok(None);
    }
    let has_override = has_sibling_milestone_override(loaded_spec_path, effective_milestone);
    let diff = if loaded_source == "planned" && !has_override {
        let live = BuildSpec::from_file(&live_path)
            .with_context(|| format!("failed to parse {}", live_path.display()))?;
        diff_passive_trees(graph, &live, loaded_spec)
    } else if loaded_source == "live" && !has_override {
        let planned = BuildSpec::from_file(&planned_path)
            .with_context(|| format!("failed to parse {}", planned_path.display()))?;
        diff_passive_trees(graph, loaded_spec, &planned)
    } else {
        let planned = BuildSpec::from_file(&planned_path)
            .with_context(|| format!("failed to parse {}", planned_path.display()))?;
        let live = BuildSpec::from_file(&live_path)
            .with_context(|| format!("failed to parse {}", live_path.display()))?;
        diff_passive_trees(graph, &live, &planned)
    };
    Ok(Some(LiveTreeDiffResponse {
        only_in_planned: diff.added.into_iter().map(|n| n.id).collect(),
        only_in_live: diff.removed.into_iter().map(|n| n.id).collect(),
    }))
}

fn build_headline_stats(outputs: &BTreeMap<String, OutputScalar>) -> HeadlineStats {
    let get_f64 = |key: &str| -> Option<f64> { outputs.get(key).and_then(OutputScalar::as_f64) };
    let finite = |key: &str| -> f64 { get_f64(key).filter(|v| v.is_finite()).unwrap_or(0.0) };
    let chaos_max_hit = get_f64("ChaosMaximumHitTaken").filter(|v| v.is_finite());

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
        mana_regen: get_f64("ManaRegenRecovery")
            .or_else(|| get_f64("ManaRegen"))
            .filter(|v| v.is_finite())
            .unwrap_or(0.0),
        life_regen: get_f64("LifeRegenRecovery")
            .or_else(|| get_f64("LifeRegen"))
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
    let res = state.resources();
    let ms_profile = res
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

    let (_, cand_validation) =
        validate_tree_inferred(&res.graph, &candidate_spec, &milestone_ctx, false);

    let target_ws = if edited_non_zero_ws.len() == 1 {
        *edited_non_zero_ws.iter().next().expect("single ws")
    } else {
        base_spec.character.weapon_set.clamp(1, 3)
    };
    let primary_group = primary_skill_group_for_ws(&base_spec, target_ws);

    if !cand_validation.legal {
        let (_, base_validation) =
            validate_tree_inferred(&res.graph, &base_spec, &milestone_ctx, false);
        let mut points_delta = cand_validation.budget.total_points_used as i64
            - base_validation.budget.total_points_used as i64;
        if points_delta == 0 {
            points_delta = cand_validation.budget.ascendancy_points_used as i64
                - base_validation.budget.ascendancy_points_used as i64;
        }
        return Ok(EvalPreviewResponse {
            legal: false,
            violations: cand_validation.violations,
            points_delta,
            deltas: EvalPreviewDeltas::default(),
        });
    }

    let base_xml = buildspec_to_xml(&base_spec, &milestone_ctx)
        .context("failed to render base XML for eval-preview")?;
    let base_spec_sig = file_sig(&spec_path);
    let baseline_key = PreviewBaselineKey {
        base_xml_hash: fnv1a_64(base_xml.as_bytes()),
        base_xml_len: base_xml.len(),
        target_ws,
        primary_group,
    };
    let cached_baseline = state.preview_cache.get(&baseline_key, &base_spec_sig);

    let (base_points_used, base_asc_points_used) = if let Some(ref cached) = cached_baseline {
        (cached.base_points_used, cached.base_asc_points_used)
    } else {
        let (_, base_validation) =
            validate_tree_inferred(&res.graph, &base_spec, &milestone_ctx, false);
        (
            base_validation.budget.total_points_used,
            base_validation.budget.ascendancy_points_used,
        )
    };

    let mut points_delta =
        cand_validation.budget.total_points_used as i64 - base_points_used as i64;
    if points_delta == 0 {
        points_delta =
            cand_validation.budget.ascendancy_points_used as i64 - base_asc_points_used as i64;
    }

    let remove_list: Vec<u32> = remove_set.into_iter().collect();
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
    let delta_opts = DeltaRequestOptions {
        output_keys: Some(EVAL_PREVIEW_OUTPUT_KEYS),
        include_skill_dps: Some(false),
        include_minion_outputs: Some(false),
        include_requirement_warnings: Some(false),
    };

    let (base_metrics, cand_metrics) = if let Some(cached) = cached_baseline {
        let results = {
            let mut sup = lock_ready_supervisor(state)?;
            sup.ensure_loaded_xml(&base_xml)
                .map_err(|e| anyhow::anyhow!("PoB2 worker failed to load base build: {e}"))?;
            sup.delta_with_options(&[candidate_override], &delta_opts)
                .map_err(|e| anyhow::anyhow!("PoB2 Tier A delta failed: {e}"))?
        };
        let cand_out = results
            .first()
            .ok_or_else(|| anyhow::anyhow!("missing candidate delta result"))?;
        (cached.outputs, PreviewMetrics::from_delta(cand_out))
    } else {
        let baseline_override = DeltaOverride {
            weapon_set: Some(target_ws),
            main_socket_group: Some(primary_group),
            use_full_dps: Some(true),
            ..Default::default()
        };
        let results = {
            let mut sup = lock_ready_supervisor(state)?;
            sup.ensure_loaded_xml(&base_xml)
                .map_err(|e| anyhow::anyhow!("PoB2 worker failed to load base build: {e}"))?;
            sup.delta_with_options(&[baseline_override, candidate_override], &delta_opts)
                .map_err(|e| anyhow::anyhow!("PoB2 Tier A delta failed: {e}"))?
        };
        let base_out = results
            .first()
            .ok_or_else(|| anyhow::anyhow!("missing baseline delta result"))?;
        let cand_out = results
            .get(1)
            .ok_or_else(|| anyhow::anyhow!("missing candidate delta result"))?;
        let base_metrics = PreviewMetrics::from_delta(base_out);
        let cand_metrics = PreviewMetrics::from_delta(cand_out);
        state.preview_cache.insert(
            baseline_key,
            CachedPreviewBaseline {
                outputs: base_metrics,
                base_points_used,
                base_asc_points_used,
                base_spec_sig,
            },
        );
        (base_metrics, cand_metrics)
    };

    let deltas = cand_metrics.deltas_from(base_metrics);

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
    let should_auto_install = body.auto_install || state.companion.auto_install_build();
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

    let toml_text = candidate_spec
        .to_toml_string()
        .context("failed to serialize updated BuildSpec")?;
    fs::write(&spec_path, toml_text)
        .with_context(|| format!("failed to write {}", spec_path.display()))?;

    profile.updated_at = current_utc_iso8601();
    save_character(&state.paths, &profile)?;
    state.overview_cache.invalidate_slug(&clean_slug);

    if should_auto_install {
        let auto_req = ExportRequest {
            install: true,
            create_dir: true,
            install_dir: None,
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
    evaluate_and_record_item_sync(state, slug, &body.raw_text, body.slot.as_deref())
}

pub(crate) fn evaluate_and_record_item_sync(
    state: &AppState,
    slug: &str,
    raw_text: &str,
    slot: Option<&str>,
) -> Result<ItemEvalUiResponse, ApiError> {
    let (clean_slug, profile, spec_path, _) =
        resolve_char_profile_and_spec_path(&state.paths, slug, "planned")?;
    let active_spec_path = character_dir(&state.paths, &clean_slug)?.join(&profile.active_spec);
    let target_path = if active_spec_path.is_file() {
        active_spec_path
    } else {
        spec_path
    };

    let normalized =
        normalize_raw_item_text(raw_text).map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
    let opts = ItemEvalOptions {
        slot: slot
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
        milestone: Some(profile.current_milestone.clone()),
    };

    let report = {
        let mut sup = lock_ready_supervisor(state)?;
        let mut session = state
            .item_eval_session
            .lock()
            .map_err(|_| ApiError::Internal(anyhow::anyhow!("item_eval_session mutex poisoned")))?;
        evaluate_item_with_session(
            &state.paths,
            &mut sup,
            &mut session,
            &target_path.display().to_string(),
            &normalized,
            ItemInputSource::Inline,
            &opts,
        )
        .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?
    };

    let loot_path = default_loot_evals_path(&state.paths, &clean_slug)?;
    let existing_count = store::count_jsonl_records(&loot_path);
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

    let res = state.resources();
    let mut sup = lock_ready_supervisor(state)?;
    let db = res.db_pool.checkout()?;

    supports_with_supervisor(
        &state.paths,
        &mut sup,
        &db,
        &res.keys,
        &res.milestones,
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

    let res = state.resources();
    let mut sup = lock_ready_supervisor(state)?;

    sensitivity_with_supervisor(
        &state.paths,
        &mut sup,
        &res.keys,
        &res.milestones,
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

    let res = state.resources();
    let db = res.db_pool.checkout()?;
    let resources = ExportResources {
        db: &db,
        index: &res.export_index,
        graph: &res.graph,
        milestones: &res.milestones,
        guardrails: &res.guardrails,
        starter_profile: &res.starter_profiles,
    };
    let report = run_export_with_resources(
        &state.paths,
        &spec_path.display().to_string(),
        &opts,
        false,
        &resources,
    )
    .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;

    let files = report.staged_files.into_iter().map(|f| f.path).collect();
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
        return Err(ApiError::BadRequest(
            "death source must not be empty".to_string(),
        ));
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
    let res = state.resources();
    let report = {
        let db = res.db_pool.checkout()?;
        let resources = DeathLogResources {
            graph: Some(&res.graph),
            db: Some(&db),
            keys: Some(&res.keys),
            guardrails: Some(&res.guardrails),
        };
        let mut sup = lock_ready_supervisor(state)?;
        record_death_with_resources(&state.paths, Some(&mut sup), &opts, &resources)
            .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?
    };
    state.invalidate_overview_cache_slug(&clean_slug);
    Ok(report)
}
