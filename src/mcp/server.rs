use std::io::{self, BufRead, Write};
use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::{Value as JsonValue, json};
use tracing::{debug, info, warn};

use crate::config::WorkspacePaths;
use crate::pob::PobSupervisor;
use crate::tree::PassiveGraph;

use super::protocol::{
    CallToolParams, CallToolResult, DEFAULT_PROTOCOL_VERSION, ERR_INVALID_PARAMS,
    ERR_METHOD_NOT_FOUND, ImplementationInfo, InitializeParams, InitializeResult, JsonRpcMessage,
    JsonRpcResponse, ListToolsResult, ServerCapabilities, ToolsCapability, empty_object,
    negotiate_protocol_version,
};
use super::tools::{ToolDispatchError, ToolExecutionContext, dispatch_tool, list_tool_definitions};

const SERVER_NAME: &str = "poe2lab";
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");
const SERVER_INSTRUCTIONS: &str = "Local deterministic Path of Exile 2 v1.0 build-crafting MCP server backed by headless PathOfBuilding-PoE2 and the local SQLite/FTS5 mechanics index. One persistent PoB2 worker is reused across PoB2-backed calls in the session.";

/// Configuration for [`McpServer`].
#[derive(Debug, Clone)]
pub struct McpServerConfig {
    /// Timeout waiting for the headless PoB2 worker `hello` frame on boot.
    pub boot_timeout: Duration,
    /// Default per-RPC request timeout for the persistent [`PobSupervisor`].
    pub default_request_timeout: Duration,
    /// When `true`, pre-boot the persistent [`PobSupervisor`] before entering the stdio loop.
    /// Defaults to `false` (lazy boot on first PoB2 tool call so MCP handshake is instant).
    pub eager_worker: bool,
}

impl Default for McpServerConfig {
    fn default() -> Self {
        Self {
            boot_timeout: Duration::from_secs(30),
            default_request_timeout: Duration::from_secs(60),
            eager_worker: false,
        }
    }
}

/// Thin local stdio Model Context Protocol (MCP) JSON-RPC 2.0 server wrapping `poe2lab` library
/// services directly while reusing a single persistent [`PobSupervisor`] across tool calls.
pub struct McpServer {
    paths: WorkspacePaths,
    config: McpServerConfig,
    supervisor: Option<PobSupervisor>,
    graph: Option<PassiveGraph>,
    initialized: bool,
    protocol_version: String,
    client_info: Option<ImplementationInfo>,
}

impl McpServer {
    pub fn new(paths: WorkspacePaths, config: McpServerConfig) -> Result<Self> {
        let supervisor = if config.eager_worker {
            Some(
                PobSupervisor::new(
                    paths.clone(),
                    config.boot_timeout,
                    config.default_request_timeout,
                )
                .context("failed to eagerly boot persistent PoB2 worker supervisor")?,
            )
        } else {
            None
        };

        Ok(Self {
            paths,
            config,
            supervisor,
            graph: None,
            initialized: false,
            protocol_version: DEFAULT_PROTOCOL_VERSION.to_string(),
            client_info: None,
        })
    }

    pub fn is_initialized(&self) -> bool {
        self.initialized
    }

    pub fn protocol_version(&self) -> &str {
        &self.protocol_version
    }

    pub fn client_info(&self) -> Option<&ImplementationInfo> {
        self.client_info.as_ref()
    }

    /// PID of the currently running persistent PoB2 LuaJIT worker, if booted.
    pub fn worker_pid(&self) -> Option<u32> {
        self.supervisor.as_ref().and_then(PobSupervisor::worker_pid)
    }

    /// Number of poison-and-restart recoveries performed by the persistent PoB2 supervisor.
    pub fn worker_restart_count(&self) -> u64 {
        self.supervisor
            .as_ref()
            .map_or(0, PobSupervisor::restart_count)
    }

    /// Runs the newline-delimited JSON-RPC 2.0 MCP loop over process `stdin`/`stdout` until EOF,
    /// then cleanly shuts down the persistent PoB2 worker.
    pub fn run_stdio(&mut self) -> Result<()> {
        let stdin = io::stdin();
        let stdout = io::stdout();
        let res = self.run_io(stdin.lock(), stdout.lock());
        self.shutdown_worker();
        res
    }

    /// Runs the newline-delimited JSON-RPC 2.0 MCP loop against arbitrary reader/writer streams.
    pub fn run_io<R: BufRead, W: Write>(&mut self, mut reader: R, mut writer: W) -> Result<()> {
        let mut line = String::new();
        loop {
            line.clear();
            let bytes = reader
                .read_line(&mut line)
                .context("failed to read MCP JSON-RPC line from input")?;
            if bytes == 0 {
                debug!("MCP input reached EOF; exiting loop");
                break;
            }

            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }

            if let Some(response) = self.handle_line(trimmed) {
                let encoded = serde_json::to_string(&response)
                    .context("failed to serialize MCP JSON-RPC response")?;
                if let Err(err) = write_response_line(&mut writer, &encoded) {
                    if err.kind() == io::ErrorKind::BrokenPipe {
                        debug!("MCP output pipe closed by client; exiting cleanly");
                        break;
                    }
                    return Err(err).context("failed to write MCP JSON-RPC response");
                }
            }
        }
        Ok(())
    }

    /// Processes a single JSON-RPC 2.0 line, returning `Some(response)` for requests/errors and
    /// `None` for notifications.
    pub fn handle_line(&mut self, line: &str) -> Option<JsonRpcResponse> {
        match JsonRpcMessage::parse_line(line) {
            Ok(msg) => self.handle_message(msg),
            Err(err_resp) => Some(*err_resp),
        }
    }

    /// Dispatches a parsed JSON-RPC 2.0 message according to the MCP specification.
    pub fn handle_message(&mut self, msg: JsonRpcMessage) -> Option<JsonRpcResponse> {
        let method = msg.method.as_str();
        debug!(method, is_notification = msg.is_notification(), "handling MCP message");

        if msg.is_notification() {
            match method {
                "notifications/initialized" | "initialized" => {
                    self.initialized = true;
                    info!(
                        protocol_version = %self.protocol_version,
                        "MCP client sent notifications/initialized"
                    );
                }
                "notifications/cancelled" | "notifications/roots/list_changed" => {
                    debug!(method, "acknowledged MCP notification");
                }
                other => {
                    debug!(method = other, "ignoring unrecognized MCP notification");
                }
            }
            return None;
        }

        let id = msg.id.expect("request message has id");
        let response = match method {
            "initialize" => self.handle_initialize(id, msg.params),
            "notifications/initialized" | "initialized" => {
                self.initialized = true;
                JsonRpcResponse::success(id, empty_object())
            }
            "ping" => JsonRpcResponse::success(id, empty_object()),
            "tools/list" => self.handle_tools_list(id, msg.params),
            "tools/call" => self.handle_tools_call(id, msg.params),
            other => JsonRpcResponse::error(
                id,
                ERR_METHOD_NOT_FOUND,
                format!("method not found: '{other}'"),
                None,
            ),
        };
        Some(response)
    }

    /// Cleanly shuts down the persistent [`PobSupervisor`] if one was booted during the session.
    pub fn shutdown_worker(&mut self) {
        if let Some(sup) = self.supervisor.take()
            && let Err(err) = sup.shutdown()
        {
            warn!(error = %err, "failed to cleanly shut down persistent PoB2 worker");
        }
    }

    fn handle_initialize(&mut self, id: JsonValue, params: JsonValue) -> JsonRpcResponse {
        let parsed: InitializeParams = match serde_json::from_value(params) {
            Ok(p) => p,
            Err(err) => {
                return JsonRpcResponse::error(
                    id,
                    ERR_INVALID_PARAMS,
                    format!("invalid initialize params: {err}"),
                    None,
                );
            }
        };

        let negotiated = negotiate_protocol_version(parsed.protocol_version.as_deref());
        self.protocol_version = negotiated.clone();
        self.client_info = parsed.client_info;
        self.initialized = true;

        let result = InitializeResult {
            protocol_version: negotiated,
            capabilities: ServerCapabilities {
                tools: ToolsCapability {
                    list_changed: false,
                },
            },
            server_info: ImplementationInfo {
                name: SERVER_NAME.to_string(),
                version: SERVER_VERSION.to_string(),
            },
            instructions: Some(SERVER_INSTRUCTIONS.to_string()),
        };

        let payload = serde_json::to_value(result).expect("InitializeResult serializes cleanly");
        JsonRpcResponse::success(id, payload)
    }

    fn handle_tools_list(&self, id: JsonValue, params: JsonValue) -> JsonRpcResponse {
        if !(params.is_object() || params.is_null()) {
            return JsonRpcResponse::error(
                id,
                ERR_INVALID_PARAMS,
                "invalid params for 'tools/list': expected object or omitted",
                None,
            );
        }

        let result = ListToolsResult {
            tools: list_tool_definitions(),
        };
        let payload = serde_json::to_value(result).expect("ListToolsResult serializes cleanly");
        JsonRpcResponse::success(id, payload)
    }

    fn handle_tools_call(&mut self, id: JsonValue, params: JsonValue) -> JsonRpcResponse {
        let call: CallToolParams = match serde_json::from_value(params) {
            Ok(p) => p,
            Err(err) => {
                return JsonRpcResponse::error(
                    id,
                    ERR_INVALID_PARAMS,
                    format!("invalid params for 'tools/call': {err}"),
                    None,
                );
            }
        };

        let mut ctx = ToolExecutionContext {
            paths: &self.paths,
            boot_timeout: self.config.boot_timeout,
            default_request_timeout: self.config.default_request_timeout,
            supervisor: &mut self.supervisor,
            graph: &mut self.graph,
        };

        match dispatch_tool(&mut ctx, &call.name, call.arguments) {
            Ok(tool_result) => {
                let payload =
                    serde_json::to_value(tool_result).expect("CallToolResult serializes cleanly");
                JsonRpcResponse::success(id, payload)
            }
            Err(ToolDispatchError::UnknownTool(name)) => JsonRpcResponse::error(
                id,
                ERR_INVALID_PARAMS,
                format!("unknown tool: '{name}'"),
                Some(json!({ "tool": name })),
            ),
            Err(ToolDispatchError::InvalidArguments(msg)) => {
                JsonRpcResponse::error(id, ERR_INVALID_PARAMS, msg, None)
            }
            Err(ToolDispatchError::ExecutionFailed(err)) => {
                warn!(tool = %call.name, error = %err, "MCP tool execution failed");
                let result = CallToolResult::tool_error(format!("{err:#}"));
                let payload =
                    serde_json::to_value(result).expect("CallToolResult serializes cleanly");
                JsonRpcResponse::success(id, payload)
            }
        }
    }
}

impl Drop for McpServer {
    fn drop(&mut self) {
        self.shutdown_worker();
    }
}

fn write_response_line<W: Write>(writer: &mut W, encoded: &str) -> io::Result<()> {
    writer.write_all(encoded.as_bytes())?;
    writer.write_all(b"\n")?;
    writer.flush()
}
