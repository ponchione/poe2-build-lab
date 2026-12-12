pub mod protocol;
pub mod supervisor;

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::json;
use thiserror::Error;

use crate::config::WorkspacePaths;

pub use protocol::{
    AppliedPassive, AppliedStateReport, AttributeChoice, ConfigValue, CoverageReport,
    DebugFaultKind, DeltaBatchResponse, DeltaNodeAdd, DeltaOverride, DeltaResult, EvalOutput,
    GemCoverage, HelloFrame, ItemCoverage, LoadResult, MutateOp, OutputScalar, PartialModLine,
    PassiveCoverage, SaveXmlResult, SkillDpsEntry, UnequippedItem, UnresolvedGem,
    UnsupportedGemLine, ValidSlotsResult, WeaponSetMismatch, WorkerBootInfo,
};
pub use supervisor::PobSupervisor;

#[derive(Debug, Error)]
pub enum WorkerError {
    #[error("failed to spawn luajit worker: {0}")]
    Spawn(#[source] std::io::Error),
    #[error("worker did not send hello within {timeout_ms}ms; stderr:\n{stderr}")]
    BootTimeout { timeout_ms: u64, stderr: String },
    #[error("worker exited before sending hello; stderr:\n{stderr}")]
    BootExited { stderr: String },
    #[error("invalid JSON frame from worker ({line}): {source}")]
    InvalidFrame {
        line: String,
        #[source]
        source: serde_json::Error,
    },
    #[error("unexpected startup frame (expected event=hello): {line}")]
    UnexpectedHello { line: String },
    #[error("I/O error communicating with worker: {0}")]
    Io(#[from] std::io::Error),
    #[error("worker request timed out after {timeout_ms}ms")]
    RequestTimeout { timeout_ms: u64 },
    #[error("worker protocol error [{code}]: {message}")]
    Protocol { code: String, message: String },
    #[error("failed to decode worker response for '{method}': {source}")]
    InvalidResponse {
        method: String,
        #[source]
        source: serde_json::Error,
    },
    #[error("no build is currently loaded in worker")]
    NoBuildLoaded,
    #[error("APPLIED_STATE_MISMATCH (state_id={state_id}): {}", report.mismatch_summary())]
    AppliedStateMismatch {
        state_id: u64,
        report: Box<AppliedStateReport>,
    },
    #[error("worker poisoned (recovered={recovered}): {reason}")]
    Poisoned { reason: String, recovered: bool },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RpcRequest {
    id: u64,
    method: String,
    params: serde_json::Value,
}

#[derive(Debug, Clone, Deserialize)]
struct RpcResponse {
    id: Option<u64>,
    ok: bool,
    result: Option<serde_json::Value>,
    error: Option<RpcErrorBody>,
}

#[derive(Debug, Clone, Deserialize)]
struct RpcErrorBody {
    code: String,
    message: String,
}

pub struct PobWorker {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout_rx: mpsc::Receiver<std::io::Result<String>>,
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
            .env("LUA_PATH", "../runtime/lua/?.lua;../runtime/lua/?/init.lua;;")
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
                if let Ok(mut buf) = stderr_clone.lock()
                    && buf.len() < 64 * 1024
                {
                    buf.push_str(&line);
                    buf.push('\n');
                }
            }
        });

        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                if tx.send(line).is_err() {
                    break;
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

        let boot_ms = start.elapsed().as_millis() as u64;
        let rss_mb = read_process_rss_mb(child.id());

        Ok(Self {
            child,
            stdin,
            stdout_rx: rx,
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

    pub fn stderr_snapshot(&self) -> String {
        self.stderr_buf.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub fn call(
        &mut self,
        method: &str,
        params: serde_json::Value,
        timeout: Duration,
    ) -> Result<serde_json::Value, WorkerError> {
        let id = self.next_id;
        self.next_id += 1;

        let req = RpcRequest {
            id,
            method: method.to_string(),
            params,
        };
        let encoded = serde_json::to_string(&req).expect("request serialization cannot fail");

        let stdin = self.stdin.as_mut().ok_or_else(|| {
            WorkerError::Io(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "worker stdin already closed",
            ))
        })?;
        stdin.write_all(encoded.as_bytes())?;
        stdin.write_all(b"\n")?;
        stdin.flush()?;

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

        let resp: RpcResponse =
            serde_json::from_str(&line).map_err(|source| WorkerError::InvalidFrame {
                line: line.clone(),
                source,
            })?;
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

        Ok(resp.result.unwrap_or(serde_json::Value::Null))
    }

    pub fn load(&mut self, xml: &str, timeout: Duration) -> Result<LoadResult, WorkerError> {
        let raw = self.call("load", json!({ "xml": xml }), timeout)?;
        serde_json::from_value(raw).map_err(|source| WorkerError::InvalidResponse {
            method: "load".to_string(),
            source,
        })
    }

    pub fn eval(
        &mut self,
        state_id: u64,
        weapon_set: Option<u8>,
        main_socket_group: Option<usize>,
        timeout: Duration,
    ) -> Result<EvalOutput, WorkerError> {
        let mut params = serde_json::Map::new();
        params.insert("state_id".to_string(), json!(state_id));
        if let Some(ws) = weapon_set {
            params.insert("weapon_set".to_string(), json!(ws));
        }
        if let Some(msg) = main_socket_group {
            params.insert("main_socket_group".to_string(), json!(msg));
        }
        let raw = self.call("eval", serde_json::Value::Object(params), timeout)?;
        serde_json::from_value(raw).map_err(|source| WorkerError::InvalidResponse {
            method: "eval".to_string(),
            source,
        })
    }

    pub fn delta(
        &mut self,
        state_id: u64,
        overrides: &[DeltaOverride],
        timeout: Duration,
    ) -> Result<DeltaBatchResponse, WorkerError> {
        let raw = self.call(
            "delta",
            json!({
                "state_id": state_id,
                "overrides": overrides,
            }),
            timeout,
        )?;
        serde_json::from_value(raw).map_err(|source| WorkerError::InvalidResponse {
            method: "delta".to_string(),
            source,
        })
    }

    pub fn mutate(
        &mut self,
        state_id: u64,
        op: &MutateOp,
        timeout: Duration,
    ) -> Result<LoadResult, WorkerError> {
        let raw = self.call(
            "mutate",
            json!({
                "state_id": state_id,
                "op": op,
            }),
            timeout,
        )?;
        serde_json::from_value(raw).map_err(|source| WorkerError::InvalidResponse {
            method: "mutate".to_string(),
            source,
        })
    }

    pub fn save_xml(&mut self, state_id: u64, timeout: Duration) -> Result<SaveXmlResult, WorkerError> {
        let raw = self.call("save_xml", json!({ "state_id": state_id }), timeout)?;
        serde_json::from_value(raw).map_err(|source| WorkerError::InvalidResponse {
            method: "save_xml".to_string(),
            source,
        })
    }

    pub fn valid_slots(
        &mut self,
        state_id: u64,
        item_raw: &str,
        timeout: Duration,
    ) -> Result<ValidSlotsResult, WorkerError> {
        let raw = self.call(
            "valid_slots",
            json!({
                "state_id": state_id,
                "item_raw": item_raw,
            }),
            timeout,
        )?;
        serde_json::from_value(raw).map_err(|source| WorkerError::InvalidResponse {
            method: "valid_slots".to_string(),
            source,
        })
    }

    pub fn shutdown(mut self) -> Result<(), WorkerError> {
        let _ = self.call("shutdown", json!({}), Duration::from_secs(3));
        self.stdin.take();
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(_status) = self.child.try_wait()? {
                return Ok(());
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                return Ok(());
            }
            thread::sleep(Duration::from_millis(20));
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

fn read_process_rss_mb(pid: u32) -> Option<f64> {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let kb: f64 = rest.split_whitespace().next()?.parse().ok()?;
            return Some((kb / 1024.0 * 10.0).round() / 10.0);
        }
    }
    None
}
