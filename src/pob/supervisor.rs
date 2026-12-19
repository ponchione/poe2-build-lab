use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::config::WorkspacePaths;

use super::protocol::{
    DebugFaultKind, DeltaOverride, DeltaRequestOptions, DeltaResult, EvalOutput,
    EvalRequestOptions, LoadResult, MutateOp, ValidSlotsResult, WorkerBootInfo,
};
use super::recovery::{
    WorkerDiagnostics, build_worker_diagnostics, hash_xml, is_poisoning_error,
    log_applied_state_mismatch, log_worker_poison, record_committed_mutation, reload_and_replay,
    spawn_and_replay_replacement,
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
    pending_boot: Option<JoinHandle<Result<PobWorker, WorkerError>>>,
    current_state_id: Option<u64>,
    last_base_xml: Option<String>,
    cached_load: Option<(u64, bool, Arc<LoadResult>)>,
    committed_mutations: Vec<MutateOp>,
    restart_count: u64,
}

impl PobSupervisor {
    fn from_parts(
        paths: WorkspacePaths,
        boot_timeout: Duration,
        request_timeout: Duration,
        worker: Option<PobWorker>,
        pending_boot: Option<JoinHandle<Result<PobWorker, WorkerError>>>,
    ) -> Self {
        Self {
            paths,
            boot_timeout,
            request_timeout,
            worker,
            pending_boot,
            current_state_id: None,
            last_base_xml: None,
            cached_load: None,
            committed_mutations: Vec::new(),
            restart_count: 0,
        }
    }

    pub fn new(
        paths: WorkspacePaths,
        boot_timeout: Duration,
        request_timeout: Duration,
    ) -> Result<Self, WorkerError> {
        let worker = PobWorker::spawn(&paths, boot_timeout)?;
        Ok(Self::from_parts(
            paths,
            boot_timeout,
            request_timeout,
            Some(worker),
            None,
        ))
    }

    pub fn with_defaults(paths: WorkspacePaths) -> Result<Self, WorkerError> {
        Self::new(paths, DEFAULT_BOOT_TIMEOUT, DEFAULT_REQUEST_TIMEOUT)
    }

    /// Spawns the LuaJIT PoB2 worker on a background thread so callers (such as `poe2lab ui`)
    /// can bind sockets immediately and transparently await readiness on the first RPC.
    pub fn spawn_background(
        paths: WorkspacePaths,
        boot_timeout: Duration,
        request_timeout: Duration,
    ) -> Self {
        let spawn_paths = paths.clone();
        let handle = thread::spawn(move || PobWorker::spawn(&spawn_paths, boot_timeout));
        Self::from_parts(paths, boot_timeout, request_timeout, None, Some(handle))
    }

    pub fn spawn_background_with_defaults(paths: WorkspacePaths) -> Self {
        Self::spawn_background(paths, DEFAULT_BOOT_TIMEOUT, DEFAULT_REQUEST_TIMEOUT)
    }

    pub fn ensure_ready(&mut self) -> Result<&WorkerBootInfo, WorkerError> {
        self.ensure_worker()?;
        Ok(self.worker.as_ref().expect("worker ensured").boot_info())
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

    pub fn committed_mutations(&self) -> &[MutateOp] {
        &self.committed_mutations
    }

    pub fn diagnostics_snapshot(&self) -> WorkerDiagnostics {
        let ready = self.worker.is_some()
            || self
                .pending_boot
                .as_ref()
                .is_some_and(JoinHandle::is_finished);
        build_worker_diagnostics(
            self.worker.as_ref(),
            ready,
            self.restart_count,
            self.current_state_id,
        )
    }

    /// Returns the cached verified [`LoadResult`] if `xml` is already loaded cleanly with zero
    /// pending mutations; otherwise reloads via [`Self::load_xml`].
    pub fn ensure_loaded_xml(&mut self, xml: &str) -> Result<LoadResult, WorkerError> {
        self.ensure_loaded_xml_inner(xml, true)
            .map(|r| (*r).clone())
    }

    /// Ensures `xml` is loaded cleanly (reusing any clean cached load without cloning),
    /// skipping full gem/item coverage collection when a reload is required.
    pub fn ensure_loaded_xml_fast(&mut self, xml: &str) -> Result<Arc<LoadResult>, WorkerError> {
        self.ensure_loaded_xml_inner(xml, false)
    }

    fn ensure_loaded_xml_inner(
        &mut self,
        xml: &str,
        require_coverage: bool,
    ) -> Result<Arc<LoadResult>, WorkerError> {
        if self.committed_mutations.is_empty()
            && self.worker.is_some()
            && self.current_state_id.is_some()
        {
            let xml_hash = hash_xml(xml);
            if let Some((cached_hash, has_cov, cached_result)) = &self.cached_load
                && *cached_hash == xml_hash
                && (!require_coverage || *has_cov)
                && self.last_base_xml.as_deref() == Some(xml)
            {
                return Ok(Arc::clone(cached_result));
            }
        }
        self.load_xml_inner(xml, require_coverage)
    }

    /// Loads a build XML and fails with [`WorkerError::AppliedStateMismatch`] if PoB2 silently
    /// dropped passives, left generic attributes unassigned, failed to resolve gems, or failed
    /// to equip items (§6.2).
    pub fn load_xml(&mut self, xml: &str) -> Result<LoadResult, WorkerError> {
        self.load_xml_inner(xml, true).map(|r| (*r).clone())
    }

    /// Loads a build XML without computing full gem/item coverage (still checking all
    /// `APPLIED_STATE_MISMATCH` invariants).
    pub fn load_xml_fast(&mut self, xml: &str) -> Result<Arc<LoadResult>, WorkerError> {
        self.load_xml_inner(xml, false)
    }

    fn load_xml_inner(
        &mut self,
        xml: &str,
        include_coverage: bool,
    ) -> Result<Arc<LoadResult>, WorkerError> {
        self.cached_load = None;
        self.ensure_worker()?;
        let timeout = self.request_timeout;
        let cov_opt = (!include_coverage).then_some(false);
        let load_res = self
            .worker
            .as_mut()
            .expect("worker ensured")
            .load_with_options(xml, cov_opt, timeout);

        match load_res {
            Ok(result) => {
                if result.applied_state.has_mismatches() {
                    log_applied_state_mismatch(
                        result.state_id,
                        &result.applied_state.mismatch_summary(),
                    );
                    if let (Some(worker), Some(prev_xml)) =
                        (self.worker.as_mut(), self.last_base_xml.as_deref())
                    {
                        match reload_and_replay(
                            worker,
                            prev_xml,
                            &self.committed_mutations,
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
                let arc = Arc::new(result);
                self.cached_load = Some((hash_xml(xml), include_coverage, Arc::clone(&arc)));
                Ok(arc)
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
        self.eval_with_options(
            weapon_set,
            main_socket_group,
            &EvalRequestOptions::default(),
        )
    }

    /// Evaluates the currently loaded state with explicit payload projection options.
    pub fn eval_with_options(
        &mut self,
        weapon_set: Option<u8>,
        main_socket_group: Option<usize>,
        opts: &EvalRequestOptions<'_>,
    ) -> Result<EvalOutput, WorkerError> {
        let state_id = self.current_state_id.ok_or(WorkerError::NoBuildLoaded)?;
        self.ensure_worker()?;
        let timeout = self.request_timeout;
        let res = self
            .worker
            .as_mut()
            .expect("worker ensured")
            .eval_with_options(state_id, weapon_set, main_socket_group, opts, timeout);
        self.handle_non_mutating_result("eval", res)
    }

    /// Evaluates an ordered batch of Tier A calculator overrides against the currently loaded
    /// state, returning one [`DeltaResult`] per override in request order.
    pub fn delta(&mut self, overrides: &[DeltaOverride]) -> Result<Vec<DeltaResult>, WorkerError> {
        self.delta_with_options(overrides, &DeltaRequestOptions::default())
    }

    /// Evaluates an ordered batch of Tier A calculator overrides with payload projection options.
    pub fn delta_with_options(
        &mut self,
        overrides: &[DeltaOverride],
        opts: &DeltaRequestOptions<'_>,
    ) -> Result<Vec<DeltaResult>, WorkerError> {
        let state_id = self.current_state_id.ok_or(WorkerError::NoBuildLoaded)?;
        self.ensure_worker()?;
        let timeout = self.request_timeout;
        let res = self
            .worker
            .as_mut()
            .expect("worker ensured")
            .delta_with_options(state_id, overrides, opts, timeout);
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
        self.cached_load = None;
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

    /// Triggers a deterministic worker fault (Lua error, Inflate guard, or busy-wait timeout)
    /// to exercise poison/restart/reload recovery in tests.
    pub fn trigger_debug_fault(
        &mut self,
        fault: DebugFaultKind,
    ) -> Result<serde_json::Value, WorkerError> {
        self.ensure_worker()?;
        let timeout = self.request_timeout;
        let res = self.worker.as_mut().expect("worker ensured").call_typed(
            "_debug_fault",
            &fault,
            timeout,
        );
        self.handle_non_mutating_result("_debug_fault", res)
    }

    pub fn shutdown(mut self) -> Result<(), WorkerError> {
        if let Some(handle) = self.pending_boot.take()
            && let Ok(Ok(worker)) = handle.join()
        {
            worker.shutdown()?;
        }
        if let Some(worker) = self.worker.take() {
            worker.shutdown()?;
        }
        self.current_state_id = None;
        self.cached_load = None;
        self.committed_mutations.clear();
        Ok(())
    }

    fn ensure_worker(&mut self) -> Result<(), WorkerError> {
        if self.worker.is_some() {
            return Ok(());
        }
        if let Some(handle) = self.pending_boot.take() {
            let worker = handle.join().map_err(|_| {
                WorkerError::Io(std::io::Error::other(
                    "background worker boot thread panicked",
                ))
            })??;
            self.worker = Some(worker);
            return Ok(());
        }
        let worker = PobWorker::spawn(&self.paths, self.boot_timeout)?;
        self.worker = Some(worker);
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
        log_worker_poison(self.worker.as_ref(), self.restart_count, &reason);
        self.worker.take();
        self.pending_boot.take();
        self.current_state_id = None;
        self.cached_load = None;
        let (worker, state_id, err) = spawn_and_replay_replacement(
            &self.paths,
            self.boot_timeout,
            self.request_timeout,
            self.last_base_xml.as_deref(),
            &self.committed_mutations,
            &mut self.restart_count,
            reason,
        );
        self.worker = worker;
        self.current_state_id = state_id;
        err
    }
}
