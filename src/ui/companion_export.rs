use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;
use tracing::{info, warn};

use crate::buildspec::BuildSpec;
use crate::character::{character_dir, validate_slug};
use crate::copilot::{
    CapturedDeathScreenshot, DeathLogResources, UpdateDeathEntryPatch, default_death_log_path,
    read_death_entries, resolve_safe_death_screenshot_path, update_death_entry_with_resources,
    validate_death_id_filename, validate_png_bytes,
};
use crate::export::{
    ExportOptions, ExportResources, FilterExportOptions, FilterExportReport, LiveBuildNotes,
    run_export_with_resources, run_filter_export_with_db,
};

use super::api::{
    ApiError, AppState, LoadedGameResources, api_error_message, resolve_char_profile_and_spec_path,
    resolve_ui_milestone_spec,
};
use super::companion::BuildAutoInstallEvent;
use super::skill_roadmap::build_skill_roadmap_sync;
use super::tree_progression::resolve_set0_leveling_order;

/// Request payload for `POST /api/characters/{slug}/export-filter`.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct ExportFilterRequest {
    pub install: bool,
    pub create_dir: bool,
    pub install_dir: Option<PathBuf>,
    pub milestone: Option<String>,
}

/// `POST /api/characters/{slug}/export-filter` — Generate (and optionally install) a build-tailored `.filter`.
pub async fn post_export_filter(
    State(state): State<Arc<AppState>>,
    AxumPath(slug): AxumPath<String>,
    Json(body): Json<ExportFilterRequest>,
) -> Result<Json<FilterExportReport>, ApiError> {
    let state_cloned = Arc::clone(&state);
    let report =
        tokio::task::spawn_blocking(move || export_filter_sync(&state_cloned, &slug, body))
            .await
            .map_err(|e| ApiError::Internal(anyhow::anyhow!("export-filter task failed: {e}")))??;
    Ok(Json(report))
}

fn export_filter_sync(
    state: &AppState,
    slug: &str,
    body: ExportFilterRequest,
) -> Result<FilterExportReport, ApiError> {
    let (clean_slug, profile, spec_path, _) =
        resolve_char_profile_and_spec_path(&state.paths, slug, "planned")?;
    let effective_ms = body
        .milestone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&profile.current_milestone)
        .to_string();
    let res = state.resources();
    let resolved = resolve_ui_milestone_spec(
        &state.paths,
        &res,
        &profile,
        &spec_path,
        "planned",
        &effective_ms,
    )?;
    let out_dir = character_dir(&state.paths, &clean_slug)?.join("export");
    let opts = FilterExportOptions {
        out_dir: Some(out_dir),
        milestone: Some(effective_ms.clone()),
        level_override: Some(profile.current_level),
        install: body.install,
        create: body.create_dir,
        install_dir: body.install_dir,
    };
    let db = res.db_pool.checkout()?;
    run_filter_export_with_db(
        &state.paths,
        &resolved.spec,
        &db,
        &clean_slug,
        profile.current_level,
        &effective_ms,
        &opts,
    )
    .map_err(|e| ApiError::BadRequest(format!("{e:#}")))
}

/// `GET /api/characters/{slug}/deaths/{death_id}/screenshot` — Loopback-only Death Summary PNG serving.
pub async fn get_death_screenshot(
    State(state): State<Arc<AppState>>,
    AxumPath((slug, death_id)): AxumPath<(String, String)>,
) -> Result<Response, ApiError> {
    let state_cloned = Arc::clone(&state);
    let png_bytes = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, ApiError> {
        let clean_slug =
            validate_slug(slug.trim()).map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
        let clean_id = validate_death_id_filename(&death_id)
            .map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
        let dir = character_dir(&state_cloned.paths, &clean_slug)?;
        if !dir.join("character.toml").is_file() {
            return Err(ApiError::NotFound(format!(
                "character '{clean_slug}' not found"
            )));
        }
        let path = resolve_safe_death_screenshot_path(&state_cloned.paths, &clean_slug, &clean_id)
            .map_err(|e| ApiError::NotFound(format!("{e:#}")))?;
        let bytes = fs::read(&path)
            .map_err(|e| ApiError::Internal(anyhow::anyhow!("failed reading screenshot: {e}")))?;
        validate_png_bytes(&bytes).map_err(|e| ApiError::BadRequest(format!("{e:#}")))?;
        Ok(bytes)
    })
    .await
    .map_err(|e| ApiError::Internal(anyhow::anyhow!("screenshot serve task failed: {e}")))??;

    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("image/png")),
            (
                header::CACHE_CONTROL,
                HeaderValue::from_static("private, no-store"),
            ),
        ],
        png_bytes,
    )
        .into_response())
}

/// Attach a newly captured `F8` screenshot to its `deaths.jsonl` entry and broadcast `death_updated`.
pub fn attach_captured_death_screenshot(state: &AppState, captured: CapturedDeathScreenshot) {
    let Ok(log_path) = default_death_log_path(&state.paths, &captured.slug) else {
        return;
    };
    let patch = UpdateDeathEntryPatch {
        screenshot_file: Some(Some(captured.screenshot_file.clone())),
        ..Default::default()
    };
    let build_input = character_dir(&state.paths, &captured.slug)
        .map(|d| d.join("spec.toml").display().to_string())
        .unwrap_or_default();
    let update_res = {
        let _guard = state.builds_gate.begin_internal_write();
        update_death_entry_with_resources(
            &state.paths,
            None,
            &log_path,
            &captured.death_id,
            &build_input,
            &patch,
            &DeathLogResources::default(),
        )
    };
    match update_res {
        Ok(Some(report)) => {
            info!(
                target: "poe2lab::companion",
                slug = %captured.slug,
                death_id = %captured.death_id,
                file = %captured.screenshot_file,
                bytes = captured.bytes,
                "attached F8 Death Summary screenshot"
            );
            state.clear_preview_and_logs_caches();
            state.companion.broadcast_json(
                "death_updated",
                &json!({
                    "slug": captured.slug,
                    "entry": report.entry,
                }),
            );
        }
        Ok(None) => {
            warn!(slug = %captured.slug, death_id = %captured.death_id, "screenshot captured for missing death entry");
        }
        Err(err) => {
            warn!(slug = %captured.slug, error = %err, "failed attaching death screenshot to deaths.jsonl");
        }
    }
}

/// Build live companion notes and hot-reload `.build` files into Windows `BuildPlanner/` when enabled.
pub fn trigger_companion_live_build_hot_reload(
    state: &AppState,
    slug: &str,
    current_level: u8,
    current_milestone: &str,
) {
    if !state.companion.auto_install_build() {
        return;
    }
    let Ok((clean_slug, _profile, spec_path, _)) =
        resolve_char_profile_and_spec_path(&state.paths, slug, "planned")
    else {
        return;
    };
    let Ok(char_dir) = character_dir(&state.paths, &clean_slug) else {
        return;
    };
    let res = state.resources();
    let live_notes = build_live_notes_for_character(
        &char_dir,
        &spec_path,
        &res,
        current_level,
        current_milestone,
    );
    let opts = ExportOptions {
        out_dir: Some(char_dir.join("export")),
        install: true,
        create: true,
        live_notes,
        ..Default::default()
    };
    let event = match res.db_pool.checkout().and_then(|db| {
        let resources = ExportResources {
            db: &db,
            index: &res.export_index,
            graph: &res.graph,
            milestones: &res.milestones,
            guardrails: &res.guardrails,
            starter_profile: &res.starter_profiles,
        };
        run_export_with_resources(
            &state.paths,
            &spec_path.display().to_string(),
            &opts,
            false,
            &resources,
        )
    }) {
        Ok(report) => {
            state
                .companion
                .note_auto_install_milestone(&clean_slug, current_milestone);
            let installed_paths = report
                .install
                .map(|i| {
                    i.installed_files
                        .into_iter()
                        .map(|f| f.destination_path)
                        .collect()
                })
                .unwrap_or_default();
            BuildAutoInstallEvent {
                slug: clean_slug,
                ok: true,
                installed_paths,
                error: None,
            }
        }
        Err(err) => {
            let msg = format!("{err:#}");
            warn!(slug = %clean_slug, error = %msg, "live .build hot-reload install failed");
            BuildAutoInstallEvent {
                slug: clean_slug,
                ok: false,
                installed_paths: Vec::new(),
                error: Some(api_error_message(&ApiError::BadRequest(msg))),
            }
        }
    };
    state.companion.record_auto_install(event);
}

fn collect_recent_survivability_gaps(char_dir: &Path) -> Vec<String> {
    let deaths_path = char_dir.join("deaths.jsonl");
    let Ok(entries) = read_death_entries(&deaths_path) else {
        return Vec::new();
    };
    let mut gaps = Vec::new();
    if let Some(latest) = entries.last() {
        for fl in &latest.implicated_floors {
            if fl.floor_passed == Some(false) {
                let summary = fl.current_summary.as_deref().unwrap_or("below floor");
                gaps.push(format!(
                    "{} {} ({})",
                    fl.layer, summary, fl.floor_requirement
                ));
            }
        }
    }
    gaps.truncate(4);
    gaps
}

fn build_live_notes_for_character(
    char_dir: &Path,
    spec_path: &Path,
    res: &LoadedGameResources,
    current_level: u8,
    current_milestone: &str,
) -> Option<LiveBuildNotes> {
    let spec = BuildSpec::from_file(spec_path).ok()?;
    let live_alloc: BTreeSet<u32> = BuildSpec::from_file(&char_dir.join("live.toml"))
        .ok()
        .map(|ls| {
            ls.tree
                .nodes
                .into_iter()
                .chain(ls.tree.weapon_set_1)
                .chain(ls.tree.weapon_set_2)
                .chain(ls.tree.weapon_set_3)
                .collect()
        })
        .unwrap_or_default();
    let order = if spec.tree.allocation_order.is_empty() {
        resolve_set0_leveling_order(&res.graph, &spec)
    } else {
        spec.tree.allocation_order.clone()
    };
    let skip_est = if live_alloc.is_empty() {
        usize::from(current_level.saturating_sub(1))
    } else {
        0
    };
    let next_passives: Vec<(String, String)> = order
        .into_iter()
        .filter(|nid| !live_alloc.contains(nid))
        .skip(skip_est)
        .filter_map(|nid| {
            let rec = res.export_index.passives.get(&nid)?;
            Some((rec.string_id.clone(), rec.name.clone()))
        })
        .take(5)
        .collect();

    let mut unlocked_gems = Vec::new();
    if let Ok(roadmap) =
        build_skill_roadmap_sync(char_dir, &spec, current_milestone, current_level, res, None)
    {
        for act in roadmap.acts.iter().filter(|a| a.is_current) {
            for step in &act.steps {
                if !step.live_done
                    && let Some(gid) = step.gem_id.as_deref()
                    && let Some(rec) = res.export_index.resolve_gem(gid)
                    && !unlocked_gems.iter().any(|(id, _)| id == &rec.id)
                {
                    unlocked_gems.push((rec.id.clone(), step.main.clone()));
                }
            }
        }
    }

    let survivability_gaps = collect_recent_survivability_gaps(char_dir);
    Some(LiveBuildNotes {
        current_level,
        current_milestone: current_milestone.to_string(),
        next_passives,
        unlocked_gems,
        survivability_gaps,
    })
}
