use std::time::Duration;

use tracing::{debug, warn};

use crate::config::WorkspacePaths;

use super::protocol::{
    DebugFaultKind, DeltaOverride, DeltaResult, EvalOutput, LoadResult, MutateOp, ValidSlotsResult,
    WorkerBootInfo,
};
use super::{PobWorker, WorkerError};

const DEFAULT_BOOT_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Supervises a single persistent [`PobWorker`] process (§6.2).
///
/// Guarantees:
/// - Tracks the current `state_id` and the last cleanly loaded base XML.
/// - Checks `APPLIED_STATE_MISMATCH` on `load_xml` and `mutate`.
/// - On any Lua error, PoB prompt error, timeout, I/O error, or error during `load`/`mutate`,
///   poisons the worker, kills it, spawns a fresh replacement, and reloads the last base XML.
pub struct PobSupervisor {
    paths: WorkspacePaths,
    boot_timeout: Duration,
    request_timeout: Duration,
    worker: Option<PobWorker>,
    current_state_id: Option<u64>,
    last_base_xml: Option<String>,
    committed_mutations: Vec<MutateOp>,
    restart_count: u64,
}

impl PobSupervisor {
    pub fn new(
        paths: WorkspacePaths,
        boot_timeout: Duration,
        request_timeout: Duration,
    ) -> Result<Self, WorkerError> {
        let worker = PobWorker::spawn(&paths, boot_timeout)?;
        Ok(Self {
            paths,
            boot_timeout,
            request_timeout,
            worker: Some(worker),
            current_state_id: None,
            last_base_xml: None,
            committed_mutations: Vec::new(),
            restart_count: 0,
        })
    }

    pub fn with_defaults(paths: WorkspacePaths) -> Result<Self, WorkerError> {
        Self::new(paths, DEFAULT_BOOT_TIMEOUT, DEFAULT_REQUEST_TIMEOUT)
    }

    pub fn set_request_timeout(&mut self, timeout: Duration) {
        self.request_timeout = timeout;
    }

    pub fn boot_info(&self) -> Option<&WorkerBootInfo> {
        self.worker.as_ref().map(PobWorker::boot_info)
    }

    pub fn worker_pid(&self) -> Option<u32> {
        self.worker.as_ref().map(PobWorker::pid)
    }

    pub fn current_state_id(&self) -> Option<u64> {
        self.current_state_id
    }

    pub fn restart_count(&self) -> u64 {
        self.restart_count
    }

    pub fn last_base_xml(&self) -> Option<&str> {
        self.last_base_xml.as_deref()
    }

    pub fn committed_mutations(&self) -> &[MutateOp] {
        &self.committed_mutations
    }

    /// Loads a build XML and fails with [`WorkerError::AppliedStateMismatch`] if PoB2 silently
    /// dropped passives, left generic attributes unassigned, failed to resolve gems, or failed
    /// to equip items (§6.2).
    pub fn load_xml(&mut self, xml: &str) -> Result<LoadResult, WorkerError> {
        self.load_xml_inner(xml, true)
    }

    /// Loads a build XML without failing on `APPLIED_STATE_MISMATCH`.
    /// Lua runtime errors, XML parse errors, and timeouts still poison and restart the worker.
    pub fn load_xml_unchecked(&mut self, xml: &str) -> Result<LoadResult, WorkerError> {
        self.load_xml_inner(xml, false)
    }

    fn load_xml_inner(&mut self, xml: &str, enforce_match: bool) -> Result<LoadResult, WorkerError> {
        self.ensure_worker()?;
        let timeout = self.request_timeout;
        let load_res = self
            .worker
            .as_mut()
            .expect("worker ensured")
            .load(xml, timeout);

        match load_res {
            Ok(result) => {
                if enforce_match && result.applied_state.has_mismatches() {
                    // Do not leave the rejected build active as current state; restore previous
                    // base XML + committed mutations if we had one so subsequent requests remain clean.
                    if let Some(prev_xml) = self.last_base_xml.clone() {
                        let committed = self.committed_mutations.clone();
                        match reload_and_replay(
                            self.worker.as_mut().expect("worker present"),
                            &prev_xml,
                            &committed,
                            timeout,
                        ) {
                            Ok(restored_state_id) => {
                                self.current_state_id = Some(restored_state_id);
                            }
                            Err(err) => {
                                let _ = self.poison_and_recover(format!(
                                    "failed to restore base state after mismatch: {err}"
                                ));
                            }
                        }
                    } else {
                        self.current_state_id = None;
                    }
                    return Err(WorkerError::AppliedStateMismatch {
                        state_id: result.state_id,
                        report: Box::new(result.applied_state),
                    });
                }

                self.current_state_id = Some(result.state_id);
                self.last_base_xml = Some(xml.to_string());
                self.committed_mutations.clear();
                Ok(result)
            }
            Err(err) => Err(self.poison_and_recover(format!("load failed: {err}"))),
        }
    }

    /// Evaluates the currently loaded state for an optional weapon set (`1 | 2 | 3`) and/or
    /// 1-based `main_socket_group`.
    pub fn eval(
        &mut self,
        weapon_set: Option<u8>,
        main_socket_group: Option<usize>,
    ) -> Result<EvalOutput, WorkerError> {
        let state_id = self.current_state_id.ok_or(WorkerError::NoBuildLoaded)?;
        self.ensure_worker()?;
        let timeout = self.request_timeout;
        let res = self.worker.as_mut().expect("worker ensured").eval(
            state_id,
            weapon_set,
            main_socket_group,
            timeout,
        );
        self.handle_non_mutating_result("eval", res)
    }

    /// Evaluates an ordered batch of Tier A calculator overrides against the currently loaded
    /// state, returning one [`DeltaResult`] per override in request order.
    pub fn delta(&mut self, overrides: &[DeltaOverride]) -> Result<Vec<DeltaResult>, WorkerError> {
        let state_id = self.current_state_id.ok_or(WorkerError::NoBuildLoaded)?;
        self.ensure_worker()?;
        let timeout = self.request_timeout;
        let res = self
            .worker
            .as_mut()
            .expect("worker ensured")
            .delta(state_id, overrides, timeout);
        self.handle_non_mutating_result("delta", res)
            .map(|batch| batch.results)
    }

    /// Applies a Tier B in-place mutation (`move_node_weapon_set`, `set_attribute_choice`,
    /// `swap_gem`, `set_config`), runs `BuildOutput()`, and verifies the applied-state report.
    ///
    /// Per §6.2, any error or mismatch during `mutate` poisons the worker, kills it, starts a
    /// fresh one, and reloads the last base XML.
    pub fn mutate(&mut self, op: MutateOp) -> Result<LoadResult, WorkerError> {
        let state_id = self.current_state_id.ok_or(WorkerError::NoBuildLoaded)?;
        self.ensure_worker()?;
        let timeout = self.request_timeout;
        let res = self
            .worker
            .as_mut()
            .expect("worker ensured")
            .mutate(state_id, &op, timeout);

        match res {
            Ok(result) => {
                if result.applied_state.has_mismatches() {
                    let mismatch_msg = result.applied_state.mismatch_summary();
                    let _ = self.poison_and_recover(format!(
                        "mutate produced APPLIED_STATE_MISMATCH ({mismatch_msg})"
                    ));
                    return Err(WorkerError::AppliedStateMismatch {
                        state_id: result.state_id,
                        report: Box::new(result.applied_state),
                    });
                }
                self.current_state_id = Some(result.state_id);
                record_committed_mutation(&mut self.committed_mutations, op);
                Ok(result)
            }
            Err(err) => Err(self.poison_and_recover(format!("mutate failed: {err}"))),
        }
    }

    /// Serializes the currently loaded build via `build:SaveDB("poe2lab")`.
    pub fn save_xml(&mut self) -> Result<String, WorkerError> {
        let state_id = self.current_state_id.ok_or(WorkerError::NoBuildLoaded)?;
        self.ensure_worker()?;
        let timeout = self.request_timeout;
        let res = self
            .worker
            .as_mut()
            .expect("worker ensured")
            .save_xml(state_id, timeout);
        self.handle_non_mutating_result("save_xml", res)
            .map(|saved| saved.xml)
    }

    /// Queries PoB2's `build.itemsTab:IsItemValidForSlot` to determine which active equipment /
    /// weapon / jewel / flask / charm slots can accept `item_raw` in the currently loaded build.
    pub fn valid_slots(&mut self, item_raw: &str) -> Result<ValidSlotsResult, WorkerError> {
        let state_id = self.current_state_id.ok_or(WorkerError::NoBuildLoaded)?;
        self.ensure_worker()?;
        let timeout = self.request_timeout;
        let res = self
            .worker
            .as_mut()
            .expect("worker ensured")
            .valid_slots(state_id, item_raw, timeout);
        self.handle_non_mutating_result("valid_slots", res)
    }

    /// Triggers a deterministic worker fault (Lua error, prompt error, Inflate/Deflate guard,
    /// or busy-wait timeout) to exercise poison/restart/reload recovery in tests.
    pub fn trigger_debug_fault(
        &mut self,
        fault: DebugFaultKind,
    ) -> Result<serde_json::Value, WorkerError> {
        self.ensure_worker()?;
        let timeout = self.request_timeout;
        let params = serde_json::to_value(fault).expect("DebugFaultKind serialization cannot fail");
        let res = self
            .worker
            .as_mut()
            .expect("worker ensured")
            .call("_debug_fault", params, timeout);
        self.handle_non_mutating_result("_debug_fault", res)
    }

    pub fn shutdown(mut self) -> Result<(), WorkerError> {
        if let Some(worker) = self.worker.take() {
            worker.shutdown()?;
        }
        self.current_state_id = None;
        self.committed_mutations.clear();
        Ok(())
    }

    fn ensure_worker(&mut self) -> Result<(), WorkerError> {
        if self.worker.is_none() {
            let worker = PobWorker::spawn(&self.paths, self.boot_timeout)?;
            self.worker = Some(worker);
        }
        Ok(())
    }

    fn handle_non_mutating_result<T>(
        &mut self,
        op_name: &str,
        res: Result<T, WorkerError>,
    ) -> Result<T, WorkerError> {
        match res {
            Ok(val) => Ok(val),
            Err(err) if is_poisoning_error(&err) => {
                Err(self.poison_and_recover(format!("{op_name} failed: {err}")))
            }
            Err(err) => Err(err),
        }
    }

    fn poison_and_recover(&mut self, reason: String) -> WorkerError {
        warn!(reason = %reason, "poisoning PoB2 worker and restarting");

        // Dropping PobWorker closes stdin, kills the process if alive, and waits on it.
        self.worker.take();
        self.current_state_id = None;

        match PobWorker::spawn(&self.paths, self.boot_timeout) {
            Ok(mut new_worker) => {
                self.restart_count += 1;
                debug!(
                    restart_count = self.restart_count,
                    pid = new_worker.pid(),
                    "spawned replacement PoB2 worker"
                );
                if let Some(base_xml) = self.last_base_xml.clone() {
                    let reload_timeout = self.request_timeout.max(self.boot_timeout);
                    let committed = self.committed_mutations.clone();
                    match reload_and_replay(&mut new_worker, &base_xml, &committed, reload_timeout) {
                        Ok(restored_state_id) => {
                            self.current_state_id = Some(restored_state_id);
                            self.worker = Some(new_worker);
                            WorkerError::Poisoned {
                                reason,
                                recovered: true,
                            }
                        }
                        Err(reload_err) => {
                            self.worker = Some(new_worker);
                            WorkerError::Poisoned {
                                reason: format!(
                                    "{reason}; worker restarted but committed state reload failed: {reload_err}"
                                ),
                                recovered: false,
                            }
                        }
                    }
                } else {
                    self.worker = Some(new_worker);
                    WorkerError::Poisoned {
                        reason,
                        recovered: true,
                    }
                }
            }
            Err(spawn_err) => WorkerError::Poisoned {
                reason: format!("{reason}; worker restart failed: {spawn_err}"),
                recovered: false,
            },
        }
    }
}

fn record_committed_mutation(log: &mut Vec<MutateOp>, op: MutateOp) {
    // Compact immediately-adjacent pure overwrites of the exact same target so hot loops
    // (such as ranking 200+ supports in one slot) replay in O(1) while preserving exact order.
    let replaces_last = match (log.last(), &op) {
        (
            Some(MutateOp::MoveNodeWeaponSet { node_id: prev_id, .. }),
            MutateOp::MoveNodeWeaponSet { node_id, .. },
        ) => prev_id == node_id,
        (
            Some(MutateOp::SetAttributeChoice { node_id: prev_id, .. }),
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
        _ => false,
    };
    if replaces_last
        && let Some(last) = log.last_mut()
    {
        *last = op;
        return;
    }
    log.push(op);
}

fn reload_and_replay(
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

fn is_poisoning_error(err: &WorkerError) -> bool {
    match err {
        WorkerError::RequestTimeout { .. }
        | WorkerError::Io(_)
        | WorkerError::InvalidFrame { .. } => true,
        WorkerError::Protocol { code, .. } => {
            matches!(code.as_str(), "LUA_ERROR" | "POB_PROMPT_ERROR" | "ID_MISMATCH")
        }
        _ => false,
    }
}
