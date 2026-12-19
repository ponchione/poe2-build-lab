use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};

use crate::character::is_live_spec_path;
use crate::config::WorkspacePaths;
use crate::pob::PobSupervisor;
use crate::tree::PassiveGraph;

use super::death_eval::evaluate_live_pass4;
use super::death_log::{
    DeathDamageKind, DeathDamageType, DeathLogEntry, DeathLogOptions, DeathLogReport,
    DeathLogResources, finish_death_log, finish_death_log_inner, map_death_to_pass4_floors,
    parse_area_mods, prepare_death_log, prepare_death_log_with_resources, read_death_entries,
    summarize_death_history,
};

static DEATH_ID_SEQ: AtomicU64 = AtomicU64::new(1);

pub(crate) fn next_death_entry_id() -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let seq = DEATH_ID_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("death-{millis}-{seq}")
}

/// Optional field updates applied to an existing [`DeathLogEntry`].
#[derive(Debug, Clone, Default)]
pub struct UpdateDeathEntryPatch {
    pub damage_type: Option<DeathDamageType>,
    pub kind: Option<DeathDamageKind>,
    pub source: Option<String>,
    pub area_mods: Option<Vec<String>>,
    pub notes: Option<Option<String>>,
    pub screenshot_file: Option<Option<String>>,
}

/// Top-level convenience entry point for `poe2lab death-log`.
///
/// Only spawns a [`PobSupervisor`] if no matching-milestone cached audit JSON with Pass 4 data
/// exists and `opts.no_eval` is false.
pub fn record_death(
    paths: &WorkspacePaths,
    opts: &DeathLogOptions,
    boot_timeout: Duration,
    request_timeout: Duration,
) -> Result<DeathLogReport> {
    let prepared = prepare_death_log(paths, opts)?;
    if prepared.needs_live_worker() {
        let (sup_res, graph_res) = std::thread::scope(|s| {
            let sup_handle =
                s.spawn(|| PobSupervisor::new(paths.clone(), boot_timeout, request_timeout));
            let graph_res = PassiveGraph::load_cached_from_workspace(paths);
            let sup_res = sup_handle
                .join()
                .map_err(|_| anyhow::anyhow!("PoB2 supervisor boot thread panicked"))
                .and_then(|r| r.map_err(anyhow::Error::from));
            (sup_res, graph_res)
        });
        match (sup_res, graph_res) {
            (Ok(mut sup), Ok(graph)) => {
                let resources = DeathLogResources {
                    graph: Some(&graph),
                    ..Default::default()
                };
                let res = finish_death_log(paths, Some(&mut sup), opts, prepared, &resources);
                let _ = sup.shutdown();
                return res;
            }
            (Ok(sup), Err(err)) => {
                let _ = sup.shutdown();
                return Err(err);
            }
            (Err(err), _) => return Err(err),
        }
    }

    finish_death_log(paths, None, opts, prepared, &DeathLogResources::default())
}

/// Record an automatically captured death event using pre-loaded workspace resources.
pub fn record_auto_death_with_resources(
    paths: &WorkspacePaths,
    sup: Option<&mut PobSupervisor>,
    opts: &DeathLogOptions,
    resources: &DeathLogResources<'_>,
) -> Result<DeathLogReport> {
    let prepared = prepare_death_log_with_resources(paths, opts, resources)?;
    finish_death_log_inner(paths, sup, opts, prepared, resources, true)
}

/// Atomically rewrite all death-log entries to `log_path`.
pub fn write_death_entries_atomic(log_path: &Path, entries: &[DeathLogEntry]) -> Result<()> {
    if let Some(parent) = log_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create directory {}", parent.display()))?;
    }
    let tmp_name = format!(
        ".{}.{}.tmp",
        log_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("deaths.jsonl"),
        next_death_entry_id()
    );
    let tmp_path = log_path.with_file_name(tmp_name);
    let mut buf = String::new();
    for entry in entries {
        let line =
            serde_json::to_string(entry).context("failed to serialize DeathLogEntry to JSON")?;
        buf.push_str(&line);
        buf.push('\n');
    }
    fs::write(&tmp_path, buf.as_bytes())
        .with_context(|| format!("failed to write temp death log {}", tmp_path.display()))?;
    fs::rename(&tmp_path, log_path).with_context(|| {
        let _ = fs::remove_file(&tmp_path);
        format!("failed to replace death log {}", log_path.display())
    })?;
    Ok(())
}

/// Update an existing logged death by `entry_id` (matching `id` or legacy `timestamp_utc`),
/// recompute Pass 4 floor implications and recommendation, and rewrite `deaths.jsonl` atomically.
pub fn update_death_entry_with_resources(
    paths: &WorkspacePaths,
    sup: Option<&mut PobSupervisor>,
    log_path: &Path,
    entry_id: &str,
    build_input: &str,
    patch: &UpdateDeathEntryPatch,
    resources: &DeathLogResources<'_>,
) -> Result<Option<DeathLogReport>> {
    let target_id = entry_id.trim();
    if target_id.is_empty() {
        bail!("death entry id must not be empty");
    }
    let mut entries = read_death_entries(log_path)?;
    let Some(idx) = entries
        .iter()
        .rposition(|e| e.id.as_deref() == Some(target_id) || e.timestamp_utc == target_id)
    else {
        return Ok(None);
    };

    let existing = &entries[idx];
    let damage_type = patch.damage_type.unwrap_or(existing.damage_type);
    let kind = patch.kind.unwrap_or(existing.kind);
    let source = match patch.source.as_deref().map(str::trim) {
        Some("") => bail!("death source must not be empty"),
        Some(s) => s.to_string(),
        None => existing.source.clone(),
    };
    let area_mods = match &patch.area_mods {
        Some(raw) => parse_area_mods(raw),
        None => existing.area_mods.clone(),
    };
    let notes = match &patch.notes {
        Some(next) => next
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        None => existing.notes.clone(),
    };
    let screenshot_file = match &patch.screenshot_file {
        Some(next) => next
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        None => existing.screenshot_file.clone(),
    };

    let needs_remap = damage_type != existing.damage_type
        || kind != existing.kind
        || area_mods != existing.area_mods;

    let updated = if !needs_remap {
        DeathLogEntry {
            schema_version: existing.schema_version,
            id: existing
                .id
                .clone()
                .or_else(|| Some(existing.timestamp_utc.clone())),
            timestamp_utc: existing.timestamp_utc.clone(),
            build_slug: existing.build_slug.clone(),
            build_input: existing.build_input.clone(),
            profile: existing.profile.clone(),
            milestone: existing.milestone.clone(),
            baseline_source: existing.baseline_source.clone(),
            baseline_level: existing.baseline_level,
            damage_type,
            kind,
            source,
            area_mods,
            notes,
            auto_logged: existing.auto_logged,
            screenshot_file,
            implicated_floors: existing.implicated_floors.clone(),
            area_mod_factors: existing.area_mod_factors.clone(),
            audit_source: existing.audit_source.clone(),
            recommendation: existing.recommendation.clone(),
        }
    } else {
        let opts = DeathLogOptions {
            build_input: build_input.to_string(),
            damage_type,
            kind,
            source: source.clone(),
            area_mods: area_mods.clone(),
            notes: notes.clone(),
            profile: Some(existing.profile.clone()),
            milestone: Some(existing.milestone.clone()),
            slug: Some(existing.build_slug.clone()),
            audit_file: None,
            log_file: Some(log_path.to_path_buf()),
            no_eval: false,
        };
        let prepared = prepare_death_log_with_resources(paths, &opts, resources)?;
        let (pass4_opt, audit_source) = if let Some((p4, src_label)) = prepared.cached_pass4 {
            (Some(p4), src_label)
        } else if prepared.needs_live_worker {
            if let Some(supervisor) = sup {
                let p4 = evaluate_live_pass4(
                    paths,
                    supervisor,
                    &prepared.spec,
                    &prepared.milestone_context,
                    &prepared.floors,
                    resources,
                )?;
                (Some(p4), "live_pass4".to_string())
            } else {
                (None, "profile_floors_only".to_string())
            }
        } else {
            (None, "profile_floors_only".to_string())
        };

        let (implicated_floors, area_mod_factors, recommendation) = map_death_to_pass4_floors(
            damage_type,
            kind,
            &area_mods,
            &prepared.effective_profile,
            &prepared.effective_milestone,
            &prepared.floors,
            pass4_opt.as_ref(),
        );

        let baseline_source = Some(if is_live_spec_path(&prepared.build_source) {
            "live".to_string()
        } else {
            "planned".to_string()
        });
        let baseline_level = Some(prepared.spec.character.level);
        DeathLogEntry {
            schema_version: existing.schema_version,
            id: existing
                .id
                .clone()
                .or_else(|| Some(existing.timestamp_utc.clone())),
            timestamp_utc: existing.timestamp_utc.clone(),
            build_slug: existing.build_slug.clone(),
            build_input: prepared.build_source,
            profile: prepared.effective_profile,
            milestone: prepared.effective_milestone,
            baseline_source,
            baseline_level,
            damage_type,
            kind,
            source,
            area_mods,
            notes,
            auto_logged: existing.auto_logged,
            screenshot_file,
            implicated_floors,
            area_mod_factors,
            audit_source,
            recommendation,
        }
    };
    entries[idx] = updated.clone();
    write_death_entries_atomic(log_path, &entries)?;
    let history = summarize_death_history(&entries);

    Ok(Some(DeathLogReport {
        log_path: log_path.display().to_string(),
        entry: updated,
        history,
    }))
}
