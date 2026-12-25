use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use serde::Deserialize;
use tracing::{info, warn};

use crate::buildspec::BuildSpec;
use crate::character::character_dir;
use crate::copilot::{
    CapturedDeathScreenshot, attach_death_screenshot, default_death_log_path, read_death_entries,
};
use crate::export::{
    ExportOptions, FilterExportOptions, FilterExportReport, FilterStrictness, LiveBuildNotes,
    run_export_with_resources, run_filter_export_with_db,
};
use crate::guardrails::types::collect_allocated_passives;
use crate::pob::PobSupervisor;

use super::api::api_milestone::{installed_paths, make_export_resources};
use super::api::api_optimizer::sensitivity_sync;
use super::api::{
    ApiError, AppState, LoadedGameResources, SensitivityRequest, lock_ready_supervisor,
    resolve_effective_milestone, resolve_planned_spec, resolve_ui_milestone_spec,
    run_blocking_json,
};
use super::companion::BuildAutoInstallEvent;
use super::skill_roadmap::build_skill_roadmap_sync;
use super::tree_progression::planned_set0_order;

/// Request payload for `POST /api/characters/{slug}/export-filter`.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct ExportFilterRequest {
    pub install: bool,
    pub create_dir: bool,
    pub install_dir: Option<PathBuf>,
    pub milestone: Option<String>,
    pub strictness: FilterStrictness,
}

/// `POST /api/characters/{slug}/export-filter` — Generate (and optionally install) a build-tailored `.filter`.
pub async fn post_export_filter(
    State(state): State<Arc<AppState>>,
    AxumPath(slug): AxumPath<String>,
    Json(body): Json<ExportFilterRequest>,
) -> Result<Json<FilterExportReport>, ApiError> {
    run_blocking_json("export-filter", move || {
        export_filter_sync(&state, &slug, body)
    })
    .await
}

fn export_filter_sync(
    state: &AppState,
    slug: &str,
    body: ExportFilterRequest,
) -> Result<FilterExportReport, ApiError> {
    let (clean_slug, profile, spec_path) = resolve_planned_spec(&state.paths, slug)?;
    let effective_ms = resolve_effective_milestone(body.milestone.as_deref(), &profile);
    let res = state.resources();
    let resolved =
        resolve_ui_milestone_spec(state, &res, &profile, &spec_path, "planned", &effective_ms)?;
    let out_dir = character_dir(&state.paths, &clean_slug)?.join("export");
    let opts = FilterExportOptions {
        out_dir: Some(out_dir),
        milestone: Some(effective_ms.clone()),
        level_override: Some(profile.current_level),
        install: body.install,
        create: body.create_dir,
        install_dir: body.install_dir,
        gear_targets: sensitivity_sync(state, &clean_slug, SensitivityRequest::default())?
            .gear_targets,
        strictness: body.strictness,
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
    .map_err(ApiError::bad_request)
}

/// Attach a newly captured `F8` screenshot to its `deaths.jsonl` entry.
pub fn attach_captured_death_screenshot(state: &AppState, captured: CapturedDeathScreenshot) {
    let _guard = state.builds_gate.begin_internal_write();
    let attached = default_death_log_path(&state.paths, &captured.slug).and_then(|log_path| {
        attach_death_screenshot(&log_path, &captured.death_id, &captured.screenshot_file)
    });
    match attached {
        Ok(true) => info!(
            target: "poe2lab::companion",
            slug = %captured.slug,
            death_id = %captured.death_id,
            file = %captured.screenshot_file,
            bytes = captured.bytes,
            "attached F8 Death Summary screenshot"
        ),
        Ok(false) => {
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
    let Ok((clean_slug, _profile, spec_path)) = resolve_planned_spec(&state.paths, slug) else {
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
        lock_ready_supervisor(state).ok().as_deref_mut(),
    );
    let opts = ExportOptions {
        out_dir: Some(char_dir.join("export")),
        install: true,
        create: true,
        live_notes,
        ..Default::default()
    };
    let exported = res.db_pool.checkout().and_then(|db| {
        let mut sup =
            lock_ready_supervisor(state).map_err(|e| anyhow::anyhow!("{}", e.message()))?;
        run_export_with_resources(
            &state.paths,
            &spec_path.display().to_string(),
            &opts,
            false,
            &make_export_resources(&res, &db),
            &mut sup,
        )
    });
    let (installed_paths, error) = match exported {
        Ok(report) => {
            state
                .companion
                .note_auto_install_milestone(&clean_slug, current_milestone);
            (installed_paths(report.install), None)
        }
        Err(err) => {
            let msg = format!("{err:#}");
            warn!(slug = %clean_slug, error = %msg, "live .build hot-reload install failed");
            (Vec::new(), Some(msg))
        }
    };
    state.companion.record_auto_install(BuildAutoInstallEvent {
        slug: clean_slug,
        ok: error.is_none(),
        installed_paths,
        error,
    });
}

fn collect_recent_survivability_gaps(char_dir: &Path) -> Vec<String> {
    let entries = read_death_entries(&char_dir.join("deaths.jsonl")).unwrap_or_default();
    let floors = entries.last().map(|latest| &latest.implicated_floors);
    floors
        .into_iter()
        .flatten()
        .filter(|floor| floor.floor_passed == Some(false))
        .take(4)
        .map(|floor| {
            let summary = floor.current_summary.as_deref().unwrap_or("below floor");
            format!("{} {summary} ({})", floor.layer, floor.floor_requirement)
        })
        .collect()
}

fn build_live_notes_for_character(
    char_dir: &Path,
    spec_path: &Path,
    res: &LoadedGameResources,
    current_level: u8,
    current_milestone: &str,
    sup: Option<&mut PobSupervisor>,
) -> Option<LiveBuildNotes> {
    let spec = BuildSpec::from_file(spec_path).ok()?;
    let live_alloc = BuildSpec::from_file(&char_dir.join("live.toml"))
        .map(|live| collect_allocated_passives(&live, None))
        .unwrap_or_default();
    let order = planned_set0_order(&res.graph, &spec);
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
    if let Ok(roadmap) = build_skill_roadmap_sync(
        char_dir,
        &spec,
        current_milestone,
        current_level,
        res,
        None,
        sup,
    ) {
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
