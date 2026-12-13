use std::time::Duration;

use tracing::debug;

use crate::config::WorkspacePaths;

use super::protocol::MutateOp;
use super::{PobWorker, WorkerError};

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
    debug!(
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
        Ok(restored_state_id) => (
            Some(new_worker),
            Some(restored_state_id),
            WorkerError::Poisoned {
                reason,
                recovered: true,
            },
        ),
        Err(reload_err) => (
            Some(new_worker),
            None,
            WorkerError::Poisoned {
                reason: format!(
                    "{reason}; worker restarted but committed state reload failed: {reload_err}"
                ),
                recovered: false,
            },
        ),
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
