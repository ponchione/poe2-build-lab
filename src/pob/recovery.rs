use std::fs;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tracing::{debug, error, info, trace, warn};

use crate::config::WorkspacePaths;

use super::protocol::MutateOp;
use super::{PobWorker, WorkerError};

const SLOW_RPC_WARN_MS: u64 = 2_000;

/// Live health and memory snapshot for the supervised headless PoB2 worker.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerDiagnostics {
    pub ready: bool,
    pub pid: Option<u32>,
    pub restart_count: u64,
    pub state_id: Option<u64>,
    pub boot_ms: Option<u64>,
    pub rss_mb: Option<f64>,
    pub recent_stderr_lines: Vec<String>,
}

pub(crate) fn read_process_rss_mb(pid: u32) -> Option<f64> {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let kb: f64 = rest.split_whitespace().next()?.parse().ok()?;
            return Some((kb / 1024.0 * 10.0).round() / 10.0);
        }
    }
    None
}

pub(crate) fn tail_stderr_lines(raw: &str, max_lines: usize) -> Vec<String> {
    let lines: Vec<String> = raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].to_vec()
}

pub(crate) fn build_worker_diagnostics(
    worker: Option<&PobWorker>,
    ready: bool,
    restart_count: u64,
    state_id: Option<u64>,
) -> WorkerDiagnostics {
    match worker {
        Some(w) => {
            let pid = w.pid();
            let boot = w.boot_info();
            WorkerDiagnostics {
                ready,
                pid: Some(pid),
                restart_count,
                state_id,
                boot_ms: Some(boot.boot_ms),
                rss_mb: read_process_rss_mb(pid).or(boot.rss_mb),
                recent_stderr_lines: tail_stderr_lines(&w.stderr_snapshot(), 12),
            }
        }
        None => WorkerDiagnostics {
            ready,
            pid: None,
            restart_count,
            state_id,
            boot_ms: None,
            rss_mb: None,
            recent_stderr_lines: Vec::new(),
        },
    }
}

pub(crate) fn log_worker_stderr_line(line: &str) {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return;
    }
    let lower = trimmed.to_ascii_lowercase();
    let is_warn = lower.contains("error")
        || lower.contains("failed")
        || lower.contains("promptmsg")
        || lower.contains("traceback")
        || lower.contains("warning")
        || lower.contains("mismatch");
    if is_warn {
        warn!(target: "poe2lab::pob::stderr", line = %trimmed, "PoB2 worker stderr");
    } else {
        debug!(target: "poe2lab::pob::stderr", line = %trimmed, "PoB2 worker stderr");
    }
}

pub(crate) fn log_worker_boot(pid: u32, boot_ms: u64, rss_mb: Option<f64>) {
    info!(
        target: "poe2lab::pob",
        pid,
        boot_ms,
        rss_mb = rss_mb.unwrap_or(0.0),
        "PoB2 worker booted"
    );
}

pub(crate) fn log_applied_state_mismatch(state_id: u64, mismatch: &str) {
    warn!(
        target: "poe2lab::pob",
        state_id,
        mismatch = %mismatch,
        "PoB2 load produced APPLIED_STATE_MISMATCH"
    );
}

pub(crate) fn log_worker_poison(worker: Option<&PobWorker>, restart_count: u64, reason: &str) {
    let stderr_tail = worker
        .map(|w| tail_stderr_lines(&w.stderr_snapshot(), 6))
        .unwrap_or_default();
    warn!(
        target: "poe2lab::pob",
        reason = %reason,
        restart_count,
        stderr_tail = ?stderr_tail,
        "poisoning PoB2 worker and restarting"
    );
}

pub(crate) fn log_rpc_outcome<T>(
    method: &str,
    req_id: u64,
    elapsed_ms: u64,
    res: &Result<T, WorkerError>,
) {
    match res {
        Err(err) => {
            warn!(
                target: "poe2lab::pob",
                method,
                req_id,
                elapsed_ms,
                error = %err,
                "PoB2 RPC failed"
            );
        }
        Ok(_) if elapsed_ms >= SLOW_RPC_WARN_MS => {
            warn!(
                target: "poe2lab::pob",
                method,
                req_id,
                elapsed_ms,
                slow = true,
                "slow PoB2 RPC"
            );
        }
        Ok(_) if matches!(method, "load" | "mutate" | "save_xml") => {
            debug!(target: "poe2lab::pob", method, req_id, elapsed_ms, "PoB2 RPC ok");
        }
        Ok(_) => {
            trace!(target: "poe2lab::pob", method, req_id, elapsed_ms, "PoB2 RPC ok");
        }
    }
}

pub(crate) fn hash_xml(xml: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in xml.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x00000100000001b3);
    }
    hash
}

pub(crate) fn record_committed_mutation(log: &mut Vec<MutateOp>, op: MutateOp) {
    let replaces_last = match (log.last(), &op) {
        (
            Some(MutateOp::MoveNodeWeaponSet {
                node_id: prev_id, ..
            }),
            MutateOp::MoveNodeWeaponSet { node_id, .. },
        ) => prev_id == node_id,
        (
            Some(MutateOp::SetAttributeChoice {
                node_id: prev_id, ..
            }),
            MutateOp::SetAttributeChoice { node_id, .. },
        ) => prev_id == node_id,
        (
            Some(MutateOp::SwapGem {
                group_index: prev_g,
                gem_index: prev_i,
                gem_id: Some(_),
                ..
            }),
            MutateOp::SwapGem {
                group_index,
                gem_index,
                gem_id: Some(_),
                ..
            },
        ) => prev_g == group_index && prev_i == gem_index,
        (
            Some(MutateOp::SetConfig {
                name: prev_name, ..
            }),
            MutateOp::SetConfig { name, .. },
        ) => prev_name == name,
        _ => false,
    };
    if replaces_last && let Some(last) = log.last_mut() {
        *last = op;
        return;
    }
    log.push(op);
}

pub(crate) fn reload_and_replay(
    worker: &mut PobWorker,
    base_xml: &str,
    committed: &[MutateOp],
    timeout: Duration,
) -> Result<u64, WorkerError> {
    let loaded = worker.load(base_xml, timeout)?;
    let mut state_id = loaded.state_id;
    for op in committed {
        let res = worker.mutate(state_id, op, timeout)?;
        if res.applied_state.has_mismatches() {
            return Err(WorkerError::AppliedStateMismatch {
                state_id: res.state_id,
                report: Box::new(res.applied_state),
            });
        }
        state_id = res.state_id;
    }
    Ok(state_id)
}

pub(crate) fn spawn_and_replay_replacement(
    paths: &WorkspacePaths,
    boot_timeout: Duration,
    request_timeout: Duration,
    last_base_xml: Option<&str>,
    committed_mutations: &[MutateOp],
    restart_count: &mut u64,
    reason: String,
) -> (Option<PobWorker>, Option<u64>, WorkerError) {
    let mut new_worker = match PobWorker::spawn(paths, boot_timeout) {
        Ok(w) => w,
        Err(spawn_err) => {
            error!(
                target: "poe2lab::pob",
                reason = %reason,
                error = %spawn_err,
                "failed to spawn replacement PoB2 worker"
            );
            return (
                None,
                None,
                WorkerError::Poisoned {
                    reason: format!("{reason}; worker restart failed: {spawn_err}"),
                    recovered: false,
                },
            );
        }
    };
    *restart_count += 1;
    info!(
        target: "poe2lab::pob",
        restart_count = *restart_count,
        pid = new_worker.pid(),
        "spawned replacement PoB2 worker"
    );
    let Some(base_xml) = last_base_xml else {
        return (
            Some(new_worker),
            None,
            WorkerError::Poisoned {
                reason,
                recovered: true,
            },
        );
    };
    let reload_timeout = request_timeout.max(boot_timeout);
    match reload_and_replay(
        &mut new_worker,
        base_xml,
        committed_mutations,
        reload_timeout,
    ) {
        Ok(restored_state_id) => {
            info!(
                target: "poe2lab::pob",
                restart_count = *restart_count,
                restored_state_id,
                replayed_mutations = committed_mutations.len(),
                "restored PoB2 worker state after poison recovery"
            );
            (
                Some(new_worker),
                Some(restored_state_id),
                WorkerError::Poisoned {
                    reason,
                    recovered: true,
                },
            )
        }
        Err(reload_err) => {
            error!(
                target: "poe2lab::pob",
                restart_count = *restart_count,
                error = %reload_err,
                "PoB2 worker restarted but committed state reload failed"
            );
            (
                Some(new_worker),
                None,
                WorkerError::Poisoned {
                    reason: format!(
                        "{reason}; worker restarted but committed state reload failed: {reload_err}"
                    ),
                    recovered: false,
                },
            )
        }
    }
}

pub(crate) fn is_poisoning_error(err: &WorkerError) -> bool {
    match err {
        WorkerError::RequestTimeout { .. }
        | WorkerError::Io(_)
        | WorkerError::InvalidFrame { .. } => true,
        WorkerError::Protocol { code, .. } => {
            matches!(
                code.as_str(),
                "LUA_ERROR" | "POB_PROMPT_ERROR" | "ID_MISMATCH"
            )
        }
        _ => false,
    }
}
