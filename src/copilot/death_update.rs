use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};

use crate::character::snapshot::boot_supervisor_with;
use crate::character::store::write_file_atomic;
use crate::config::WorkspacePaths;
use crate::pob::PobSupervisor;
use crate::tree::PassiveGraph;

use super::death_log::{
    DeathLogEntry, DeathLogOptions, DeathLogReport, DeathLogResources, finish_death_log,
    prepare_death_log, read_death_entries,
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
    let no_resources = DeathLogResources::default();
    let prepared = prepare_death_log(paths, opts, &no_resources)?;
    if prepared.needs_live_worker {
        let (mut sup, graph) = boot_supervisor_with(paths, boot_timeout, request_timeout, || {
            PassiveGraph::load_cached_from_workspace(paths)
        })?;
        let resources = DeathLogResources {
            graph: Some(&graph),
            ..Default::default()
        };
        let res = finish_death_log(paths, Some(&mut sup), opts, prepared, &resources, false);
        let _ = sup.shutdown();
        return res;
    }
    finish_death_log(paths, None, opts, prepared, &no_resources, false)
}

/// Record a death event using the caller's worker and pre-loaded workspace resources.
pub fn record_death_with_resources(
    paths: &WorkspacePaths,
    sup: Option<&mut PobSupervisor>,
    opts: &DeathLogOptions,
    resources: &DeathLogResources<'_>,
    auto_logged: bool,
) -> Result<DeathLogReport> {
    let prepared = prepare_death_log(paths, opts, resources)?;
    finish_death_log(paths, sup, opts, prepared, resources, auto_logged)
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

/// Set `screenshot_file` on the logged death matching `entry_id` (its `id` or legacy
/// `timestamp_utc`) and rewrite `deaths.jsonl` atomically. Returns whether an entry matched.
pub fn attach_death_screenshot(
    log_path: &Path,
    entry_id: &str,
    screenshot_file: &str,
) -> Result<bool> {
    let mut entries = read_death_entries(log_path)?;
    let Some(entry) = entries
        .iter_mut()
        .rfind(|e| e.id.as_deref() == Some(entry_id) || e.timestamp_utc == entry_id)
    else {
        return Ok(false);
    };
    entry.screenshot_file = Some(screenshot_file.to_string());
    write_death_entries_atomic(log_path, &entries)?;
    Ok(true)
}
