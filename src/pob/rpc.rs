use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::delta::DeltaOverride;
use super::protocol::{AppliedStateReport, MutateOp};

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

#[derive(Serialize)]
pub(crate) struct RpcRequestRef<'a, P: Serialize> {
    pub id: u64,
    pub method: &'a str,
    pub params: &'a P,
}

#[derive(Debug, Deserialize)]
#[serde(bound(deserialize = "R: serde::Deserialize<'de>"))]
pub(crate) struct RpcResponseTyped<R> {
    pub id: Option<u64>,
    pub ok: bool,
    pub result: Option<R>,
    pub error: Option<RpcErrorBody>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct RpcErrorBody {
    pub code: String,
    pub message: String,
}

#[derive(Serialize)]
pub(crate) struct EmptyParams {}

#[derive(Serialize)]
pub(crate) struct LoadParams<'a> {
    pub xml: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_coverage: Option<bool>,
}

#[derive(Serialize)]
pub(crate) struct EvalParams<'a> {
    pub state_id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weapon_set: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub main_socket_group: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_coverage: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_warnings: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_keys: Option<&'a [&'a str]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_skill_dps: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_minion_outputs: Option<bool>,
}

#[derive(Serialize)]
pub(crate) struct DeltaParams<'a> {
    pub state_id: u64,
    pub overrides: &'a [DeltaOverride],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_keys: Option<&'a [&'a str]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_skill_dps: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_minion_outputs: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_requirement_warnings: Option<bool>,
}

#[derive(Serialize)]
pub(crate) struct MutateParams<'a> {
    pub state_id: u64,
    pub op: &'a MutateOp,
}

#[derive(Serialize)]
pub(crate) struct SaveXmlParams {
    pub state_id: u64,
}

#[derive(Serialize)]
pub(crate) struct ValidSlotsParams<'a> {
    pub state_id: u64,
    pub item_raw: &'a str,
}
