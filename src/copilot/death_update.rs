use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};

use crate::character::snapshot::boot_supervisor_with;
use crate::character::store::write_file_atomic;
use crate::character::validate::non_empty_trimmed;
use crate::config::WorkspacePaths;
use crate::pob::PobSupervisor;
use crate::tree::PassiveGraph;

use super::death_log::{
    DeathDamageKind, DeathDamageType, DeathLogEntry, DeathLogOptions, DeathLogReport,
    DeathLogResources, finish_death_log, finish_death_log_inner, map_death_to_pass4_floors,
    parse_area_mods, prepare_death_log, prepare_death_log_with_resources, read_death_entries,
    resolve_pass4, summarize_death_history,
};
use super::item_eval::baseline_source_label;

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
        let (mut sup, graph) = boot_supervisor_with(paths, boot_timeout, request_timeout, || {
            PassiveGraph::load_cached_from_workspace(paths)
        })?;
        let resources = DeathLogResources {
            graph: Some(&graph),
            ..Default::default()
        };
        let res = finish_death_log(paths, Some(&mut sup), opts, prepared, &resources);
        let _ = sup.shutdown();
        return res;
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
    let mut buf = String::new();
    for entry in entries {
        buf.push_str(
            &serde_json::to_string(entry).context("failed to serialize DeathLogEntry to JSON")?,
        );
        buf.push('\n');
    }
    write_file_atomic(log_path, buf.as_bytes())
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

    let mut updated = entries[idx].clone();
    if updated.id.is_none() {
        updated.id = Some(updated.timestamp_utc.clone());
    }
    let damage_type = patch.damage_type.unwrap_or(updated.damage_type);
    let kind = patch.kind.unwrap_or(updated.kind);
    if let Some(raw_src) = patch.source.as_deref().map(str::trim) {
        if raw_src.is_empty() {
            bail!("death source must not be empty");
        }
        updated.source = raw_src.to_string();
    }
    let area_mods = match &patch.area_mods {
        Some(raw) => parse_area_mods(raw),
        None => updated.area_mods.clone(),
    };
    if let Some(next) = &patch.notes {
        updated.notes = non_empty_trimmed(next.as_deref()).map(ToOwned::to_owned);
    }
    if let Some(next) = &patch.screenshot_file {
        updated.screenshot_file = non_empty_trimmed(next.as_deref()).map(ToOwned::to_owned);
    }

    let needs_remap = damage_type != updated.damage_type
        || kind != updated.kind
        || area_mods != updated.area_mods;
    updated.damage_type = damage_type;
    updated.kind = kind;
    updated.area_mods = area_mods;

    if needs_remap {
        let opts = DeathLogOptions {
            build_input: build_input.to_string(),
            damage_type,
            kind,
            source: updated.source.clone(),
            area_mods: updated.area_mods.clone(),
            notes: updated.notes.clone(),
            profile: Some(updated.profile.clone()),
            milestone: Some(updated.milestone.clone()),
            slug: Some(updated.build_slug.clone()),
            audit_file: None,
            log_file: Some(log_path.to_path_buf()),
            no_eval: false,
        };
        let mut prepared = prepare_death_log_with_resources(paths, &opts, resources)?;
        let (pass4_opt, audit_source) = resolve_pass4(paths, sup, &mut prepared, resources)?;
        let (implicated_floors, area_mod_factors, recommendation) = map_death_to_pass4_floors(
            damage_type,
            kind,
            &updated.area_mods,
            &prepared.effective_profile,
            &prepared.effective_milestone,
            &prepared.floors,
            pass4_opt.as_ref(),
        );
        updated.baseline_source = Some(baseline_source_label(&prepared.build_source));
        updated.baseline_level = Some(prepared.spec.character.level);
        updated.build_input = prepared.build_source;
        updated.profile = prepared.effective_profile;
        updated.milestone = prepared.effective_milestone;
        updated.implicated_floors = implicated_floors;
        updated.area_mod_factors = area_mod_factors;
        updated.audit_source = audit_source;
        updated.recommendation = recommendation;
    }

    entries[idx] = updated.clone();
    write_death_entries_atomic(log_path, &entries)?;
    let history = summarize_death_history(&entries);
    Ok(Some(DeathLogReport {
        log_path: log_path.display().to_string(),
        entry: updated,
        history,
    }))
}
