use serde::{Deserialize, Serialize};
use serde_json::{Map as JsonMap, Value as JsonValue, json};

pub const JSONRPC_VERSION: &str = "2.0";

/// Supported Model Context Protocol revisions (oldest to newest).
pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] =
    &["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];

/// Default/preferred MCP protocol version returned when client requests an unrecognized version.
pub const DEFAULT_PROTOCOL_VERSION: &str = "2025-06-18";

/// Standard JSON-RPC 2.0 error codes.
pub const ERR_PARSE_ERROR: i64 = -32700;
pub const ERR_INVALID_REQUEST: i64 = -32600;
pub const ERR_METHOD_NOT_FOUND: i64 = -32601;
pub const ERR_INVALID_PARAMS: i64 = -32602;
pub const ERR_INTERNAL_ERROR: i64 = -32603;

/// Parsed inbound JSON-RPC 2.0 message distinguishing requests (with `id`) from notifications (no `id`).
#[derive(Debug, Clone)]
pub struct JsonRpcMessage {
    /// `Some(id)` for a request (including explicit `"id": null`), `None` for a notification.
    pub id: Option<JsonValue>,
    pub method: String,
    pub params: JsonValue,
}

impl JsonRpcMessage {
    pub fn parse_line(line: &str) -> Result<Self, Box<JsonRpcResponse>> {
        let value: JsonValue = serde_json::from_str(line).map_err(|err| {
            Box::new(JsonRpcResponse::error(
                JsonValue::Null,
                ERR_PARSE_ERROR,
                format!("parse error: {err}"),
                None,
            ))
        })?;

        let Some(obj) = value.as_object() else {
            return Err(Box::new(JsonRpcResponse::error(
                JsonValue::Null,
                ERR_INVALID_REQUEST,
                "invalid request: JSON-RPC message must be a JSON object",
                None,
            )));
        };

        let id = obj.get("id").cloned();
        if let Some(ref id_val) = id
            && !(id_val.is_string() || id_val.is_number() || id_val.is_null())
        {
            return Err(Box::new(JsonRpcResponse::error(
                JsonValue::Null,
                ERR_INVALID_REQUEST,
                "invalid request: 'id' must be a string, number, or null",
                None,
            )));
        }

        let response_id = id.clone().unwrap_or(JsonValue::Null);

        match obj.get("jsonrpc").and_then(JsonValue::as_str) {
            Some(JSONRPC_VERSION) => {}
            _ => {
                return Err(Box::new(JsonRpcResponse::error(
                    response_id,
                    ERR_INVALID_REQUEST,
                    "invalid request: 'jsonrpc' must be \"2.0\"",
                    None,
                )));
            }
        }

        let Some(method) = obj.get("method").and_then(JsonValue::as_str) else {
            return Err(Box::new(JsonRpcResponse::error(
                response_id,
                ERR_INVALID_REQUEST,
                "invalid request: 'method' must be a string",
                None,
            )));
        };

        let params = obj
            .get("params")
            .cloned()
            .unwrap_or_else(|| JsonValue::Object(JsonMap::new()));

        Ok(Self {
            id,
            method: method.to_string(),
            params,
        })
    }

    pub fn is_notification(&self) -> bool {
        self.id.is_none()
    }
}

/// Outbound JSON-RPC 2.0 response object.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    pub id: JsonValue,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<JsonValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

impl JsonRpcResponse {
    pub fn success(id: JsonValue, result: JsonValue) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_string(),
            id,
            result: Some(result),
            error: None,
        }
    }

    pub fn error(
        id: JsonValue,
        code: i64,
        message: impl Into<String>,
        data: Option<JsonValue>,
    ) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_string(),
            id,
            result: None,
            error: Some(JsonRpcError {
                code,
                message: message.into(),
                data,
            }),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcError {
    pub code: i64,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<JsonValue>,
}

#[derive(Serialize)]
pub(crate) struct JsonRpcResponseRef<'a, T: Serialize> {
    pub jsonrpc: &'static str,
    pub id: &'a JsonValue,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<&'a JsonRpcError>,
}

#[derive(Serialize)]
pub(crate) struct ListToolsResultRef<'a> {
    pub tools: &'a [ToolDefinition],
}

/// MCP `initialize` request parameters.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeParams {
    #[serde(default)]
    pub protocol_version: Option<String>,
    #[serde(default)]
    pub capabilities: JsonValue,
    #[serde(default)]
    pub client_info: Option<ImplementationInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImplementationInfo {
    pub name: String,
    pub version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolsCapability {
    pub list_changed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerCapabilities {
    pub tools: ToolsCapability,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeResult {
    pub protocol_version: String,
    pub capabilities: ServerCapabilities,
    pub server_info: ImplementationInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
}

/// MCP tool definition entry returned by `tools/list`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub input_schema: JsonValue,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListToolsResult {
    pub tools: Vec<ToolDefinition>,
}

/// MCP `tools/call` request parameters.
#[derive(Debug, Clone, Deserialize)]
pub struct CallToolParams {
    pub name: String,
    #[serde(default)]
    pub arguments: Option<JsonValue>,
}

/// MCP content block inside `CallToolResult`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TextContent {
    #[serde(rename = "type")]
    pub kind: String,
    pub text: String,
}

impl TextContent {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            kind: "text".to_string(),
            text: text.into(),
        }
    }
}

/// MCP `tools/call` response payload.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallToolResult {
    pub content: Vec<TextContent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub structured_content: Option<JsonValue>,
    pub is_error: bool,
}

impl CallToolResult {
    /// Serializes a strongly-typed service report so `content[0].text` matches
    /// `serde_json::to_string_pretty(&report)` (exact CLI `--json` parity) and
    /// `structuredContent` carries the parsed JSON object.
    pub fn from_serializable<T: Serialize>(report: &T) -> Result<Self, serde_json::Error> {
        let text = serde_json::to_string_pretty(report)?;
        let value = serde_json::to_value(report)?;
        let structured_content = if value.is_object() { Some(value) } else { None };
        Ok(Self {
            content: vec![TextContent::text(text)],
            structured_content,
            is_error: false,
        })
    }

    pub fn tool_error(message: impl Into<String>) -> Self {
        Self {
            content: vec![TextContent::text(message)],
            structured_content: None,
            is_error: true,
        }
    }
}

/// Negotiate MCP protocol version per spec: echo the client's version when supported,
/// otherwise advertise our default/latest supported protocol version.
pub fn negotiate_protocol_version(requested: Option<&str>) -> String {
    if let Some(req) = requested
        && SUPPORTED_PROTOCOL_VERSIONS.contains(&req)
    {
        return req.to_string();
    }
    DEFAULT_PROTOCOL_VERSION.to_string()
}

pub fn empty_object() -> JsonValue {
    json!({})
}
