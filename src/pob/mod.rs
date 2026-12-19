mod delta;
pub mod protocol;
mod recovery;
mod rpc;
pub mod supervisor;
#[cfg(test)]
mod tests;
mod visitors;

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::config::WorkspacePaths;

pub use delta::{EquippedWeaponSummary, WeaponFlagState};
pub use protocol::{
    AppliedPassive, AppliedStateReport, AttributeChoice, ConfigValue, CoverageReport,
    DebugFaultKind, DeltaBatchResponse, DeltaNodeAdd, DeltaOverride, DeltaRequestOptions,
    DeltaResult, DeltaSwapGem, EvalOutput, EvalRequestOptions, GemCoverage, HelloFrame,
    ItemCoverage, LoadResult, MutateOp, OutputScalar, PartialModLine, PassiveCoverage,
    SaveXmlResult, SkillDpsEntry, UnequippedItem, UnresolvedGem, UnsupportedGemLine,
    ValidSlotsResult, WeaponSetMismatch, WorkerBootInfo,
};
pub use recovery::WorkerDiagnostics;
pub use rpc::WorkerError;
use rpc::{
    DeltaParams, EmptyParams, EvalParams, LoadParams, MutateParams, RpcErrorBody, RpcRequestRef,
    RpcResponseTyped, SaveXmlParams, ValidSlotsParams,
};
pub use supervisor::PobSupervisor;

const MAX_RECYCLED_CAPACITY: usize = 2 * 1024 * 1024;
const DEFAULT_WRITE_CAPACITY: usize = 16 * 1024;
const DEFAULT_READ_CAPACITY: usize = 32 * 1024;
const SHUTDOWN_BACKOFF_MS: [u64; 5] = [1, 2, 5, 10, 20];

pub struct PobWorker {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout_rx: mpsc::Receiver<std::io::Result<String>>,
    recycle_tx: mpsc::Sender<String>,
    write_buf: Vec<u8>,
    stderr_buf: Arc<Mutex<String>>,
    next_id: u64,
    boot_info: WorkerBootInfo,
}

impl PobWorker {
    pub fn spawn(paths: &WorkspacePaths, boot_timeout: Duration) -> Result<Self, WorkerError> {
        let start = Instant::now();
        let luajit = paths.luajit_bin();
        let worker_script = paths.worker_script();
        let pob_src = paths.pob2_src_dir();
        let lua_cpath = format!("{}/?.so;;", paths.luautf8_lib_dir().display());

        let mut child = Command::new(&luajit)
            .arg(&worker_script)
            .current_dir(&pob_src)
            .env(
                "LUA_PATH",
                "../runtime/lua/?.lua;../runtime/lua/?/init.lua;;",
            )
            .env("LUA_CPATH", lua_cpath)
            .env_remove("REGENERATE_MOD_CACHE")
            .env_remove("CI")
            .env_remove("LUA_INIT")
            .env_remove("LUA_INIT_5_1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(WorkerError::Spawn)?;

        let stdin = child.stdin.take();
        let stdout = child.stdout.take().expect("stdout piped");
        let stderr = child.stderr.take().expect("stderr piped");

        let stderr_buf = Arc::new(Mutex::new(String::new()));
        let stderr_clone = Arc::clone(&stderr_buf);
        thread::spawn(move || {
            let reader = BufReader::new(stderr);
            for line in reader.lines().map_while(Result::ok) {
                recovery::log_worker_stderr_line(&line);
                if let Ok(mut buf) = stderr_clone.lock()
                    && buf.len() < 64 * 1024
                {
                    buf.push_str(&line);
                    buf.push('\n');
                }
            }
        });

        let (tx, rx) = mpsc::channel::<std::io::Result<String>>();
        let (recycle_tx, recycle_rx) = mpsc::channel::<String>();
        thread::spawn(move || {
            let mut reader = BufReader::with_capacity(64 * 1024, stdout);
            loop {
                let mut buf = recycle_rx
                    .try_recv()
                    .unwrap_or_else(|_| String::with_capacity(DEFAULT_READ_CAPACITY));
                buf.clear();
                match reader.read_line(&mut buf) {
                    Ok(0) => break,
                    Ok(_) => {
                        while buf.ends_with('\n') || buf.ends_with('\r') {
                            buf.pop();
                        }
                        if tx.send(Ok(buf)).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(Err(e));
                        break;
                    }
                }
            }
        });

        let hello_line = match rx.recv_timeout(boot_timeout) {
            Ok(Ok(line)) => line,
            Ok(Err(e)) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(WorkerError::Io(e));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let _ = child.kill();
                let _ = child.wait();
                let stderr = stderr_buf.lock().map(|s| s.clone()).unwrap_or_default();
                return Err(WorkerError::BootTimeout {
                    timeout_ms: boot_timeout.as_millis() as u64,
                    stderr,
                });
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let _ = child.wait();
                let stderr = stderr_buf.lock().map(|s| s.clone()).unwrap_or_default();
                return Err(WorkerError::BootExited { stderr });
            }
        };

        let hello: HelloFrame = match serde_json::from_str(&hello_line) {
            Ok(h) => h,
            Err(source) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(WorkerError::InvalidFrame {
                    line: hello_line,
                    source,
                });
            }
        };
        if hello.event != "hello" {
            let _ = child.kill();
            let _ = child.wait();
            return Err(WorkerError::UnexpectedHello { line: hello_line });
        }
        let _ = recycle_tx.send(hello_line);

        let boot_ms = start.elapsed().as_millis() as u64;
        let rss_mb = recovery::read_process_rss_mb(child.id());
        recovery::log_worker_boot(child.id(), boot_ms, rss_mb);

        Ok(Self {
            child,
            stdin,
            stdout_rx: rx,
            recycle_tx,
            write_buf: Vec::with_capacity(DEFAULT_WRITE_CAPACITY),
            stderr_buf,
            next_id: 1,
            boot_info: WorkerBootInfo {
                hello,
                boot_ms,
                rss_mb,
            },
        })
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn boot_info(&self) -> &WorkerBootInfo {
        &self.boot_info
    }

    pub(crate) fn stderr_snapshot(&self) -> String {
        self.stderr_buf
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default()
    }

    pub fn call_typed<P: Serialize, R: DeserializeOwned>(
        &mut self,
        method: &str,
        params: &P,
        timeout: Duration,
    ) -> Result<R, WorkerError> {
        let id = self.next_id;
        self.next_id += 1;
        let started = Instant::now();
        let out = self.call_typed_inner(id, method, params, timeout);
        recovery::log_rpc_outcome(method, id, started.elapsed().as_millis() as u64, &out);
        out
    }

    fn call_typed_inner<P: Serialize, R: DeserializeOwned>(
        &mut self,
        id: u64,
        method: &str,
        params: &P,
        timeout: Duration,
    ) -> Result<R, WorkerError> {
        self.write_buf.clear();
        let req = RpcRequestRef { id, method, params };
        serde_json::to_writer(&mut self.write_buf, &req)
            .expect("request serialization cannot fail");
        self.write_buf.push(b'\n');

        let stdin = self.stdin.as_mut().ok_or_else(|| {
            WorkerError::Io(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "worker stdin already closed",
            ))
        })?;
        stdin.write_all(&self.write_buf)?;
        stdin.flush()?;
        if self.write_buf.capacity() > MAX_RECYCLED_CAPACITY {
            self.write_buf = Vec::with_capacity(DEFAULT_WRITE_CAPACITY);
        }

        let line = match self.stdout_rx.recv_timeout(timeout) {
            Ok(Ok(line)) => line,
            Ok(Err(e)) => return Err(WorkerError::Io(e)),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                return Err(WorkerError::RequestTimeout {
                    timeout_ms: timeout.as_millis() as u64,
                });
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(WorkerError::Io(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "worker stdout closed unexpectedly",
                )));
            }
        };

        let resp: RpcResponseTyped<R> = match serde_json::from_str(&line) {
            Ok(parsed) => {
                if line.capacity() <= MAX_RECYCLED_CAPACITY {
                    let _ = self.recycle_tx.send(line);
                }
                parsed
            }
            Err(source) => {
                if serde_json::from_str::<serde::de::IgnoredAny>(&line).is_ok() {
                    if line.capacity() <= MAX_RECYCLED_CAPACITY {
                        let _ = self.recycle_tx.send(line);
                    }
                    return Err(WorkerError::InvalidResponse {
                        method: method.to_string(),
                        source,
                    });
                }
                return Err(WorkerError::InvalidFrame { line, source });
            }
        };

        if resp.id != Some(id) {
            return Err(WorkerError::Protocol {
                code: "ID_MISMATCH".to_string(),
                message: format!("expected response id {id}, got {:?}", resp.id),
            });
        }
        if !resp.ok {
            let err = resp.error.unwrap_or(RpcErrorBody {
                code: "UNKNOWN".to_string(),
                message: "worker returned ok=false without error body".to_string(),
            });
            return Err(WorkerError::Protocol {
                code: err.code,
                message: err.message,
            });
        }

        match resp.result {
            Some(val) => Ok(val),
            None => serde_json::from_str("null").map_err(|source| WorkerError::InvalidResponse {
                method: method.to_string(),
                source,
            }),
        }
    }

    pub fn call(
        &mut self,
        method: &str,
        params: serde_json::Value,
        timeout: Duration,
    ) -> Result<serde_json::Value, WorkerError> {
        self.call_typed(method, &params, timeout)
    }

    pub fn load(&mut self, xml: &str, timeout: Duration) -> Result<LoadResult, WorkerError> {
        self.load_with_options(xml, None, timeout)
    }

    pub fn load_with_options(
        &mut self,
        xml: &str,
        include_coverage: Option<bool>,
        timeout: Duration,
    ) -> Result<LoadResult, WorkerError> {
        self.call_typed(
            "load",
            &LoadParams {
                xml,
                include_coverage,
            },
            timeout,
        )
    }

    pub fn eval(
        &mut self,
        state_id: u64,
        weapon_set: Option<u8>,
        main_socket_group: Option<usize>,
        timeout: Duration,
    ) -> Result<EvalOutput, WorkerError> {
        self.eval_with_options(
            state_id,
            weapon_set,
            main_socket_group,
            &EvalRequestOptions::default(),
            timeout,
        )
    }

    pub fn eval_with_options(
        &mut self,
        state_id: u64,
        weapon_set: Option<u8>,
        main_socket_group: Option<usize>,
        opts: &EvalRequestOptions<'_>,
        timeout: Duration,
    ) -> Result<EvalOutput, WorkerError> {
        let params = EvalParams {
            state_id,
            weapon_set,
            main_socket_group,
            include_coverage: opts.include_coverage,
            include_warnings: opts.include_warnings,
            output_keys: opts.output_keys,
            include_skill_dps: opts.include_skill_dps,
            include_minion_outputs: opts.include_minion_outputs,
        };
        self.call_typed("eval", &params, timeout)
    }

    pub fn delta_with_options(
        &mut self,
        state_id: u64,
        overrides: &[DeltaOverride],
        opts: &DeltaRequestOptions<'_>,
        timeout: Duration,
    ) -> Result<DeltaBatchResponse, WorkerError> {
        let params = DeltaParams {
            state_id,
            overrides,
            output_keys: opts.output_keys,
            include_skill_dps: opts.include_skill_dps,
            include_minion_outputs: opts.include_minion_outputs,
            include_requirement_warnings: opts.include_requirement_warnings,
        };
        self.call_typed("delta", &params, timeout)
    }

    pub fn mutate(
        &mut self,
        state_id: u64,
        op: &MutateOp,
        timeout: Duration,
    ) -> Result<LoadResult, WorkerError> {
        self.call_typed("mutate", &MutateParams { state_id, op }, timeout)
    }

    pub fn save_xml(
        &mut self,
        state_id: u64,
        timeout: Duration,
    ) -> Result<SaveXmlResult, WorkerError> {
        self.call_typed("save_xml", &SaveXmlParams { state_id }, timeout)
    }

    pub fn valid_slots(
        &mut self,
        state_id: u64,
        item_raw: &str,
        timeout: Duration,
    ) -> Result<ValidSlotsResult, WorkerError> {
        self.call_typed(
            "valid_slots",
            &ValidSlotsParams { state_id, item_raw },
            timeout,
        )
    }

    pub fn shutdown(mut self) -> Result<(), WorkerError> {
        let _: Result<serde_json::Value, _> =
            self.call_typed("shutdown", &EmptyParams {}, Duration::from_secs(3));
        self.stdin.take();
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut backoff_idx = 0usize;
        loop {
            if let Some(_status) = self.child.try_wait()? {
                return Ok(());
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                return Ok(());
            }
            let sleep_ms = SHUTDOWN_BACKOFF_MS[backoff_idx.min(SHUTDOWN_BACKOFF_MS.len() - 1)];
            backoff_idx += 1;
            thread::sleep(Duration::from_millis(sleep_ms));
        }
    }
}

impl Drop for PobWorker {
    fn drop(&mut self) {
        self.stdin.take();
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}
