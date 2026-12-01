use serde::{Deserialize, Serialize};

// OpenAPI schemas are only needed by the server binary (`server` feature).
#[derive(Deserialize)]
#[cfg_attr(feature = "server", derive(utoipa::ToSchema))]
#[cfg_attr(
    feature = "server",
    schema(example = json!({
    "jsonrpc": "2.0",
    "id": 1,
    "method": "tools/list",
    "params": {}
}))
)]
pub struct JsonRpcRequest {
    #[allow(dead_code)]
    pub jsonrpc: String,
    #[cfg_attr(feature = "server", schema(value_type = Option<serde_json::Value>))]
    pub id: Option<serde_json::Value>,
    pub method: String,
    #[serde(default)]
    #[cfg_attr(feature = "server", schema(value_type = serde_json::Value))]
    pub params: serde_json::Value,
}

#[derive(Serialize)]
#[cfg_attr(feature = "server", derive(utoipa::ToSchema))]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    #[cfg_attr(feature = "server", schema(value_type = Option<serde_json::Value>))]
    pub id: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "server", schema(value_type = Option<serde_json::Value>))]
    pub result: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

/// A JSON-RPC error object. The constructors below build the errors MCP
/// defines, with the codes and `data` shapes of the protocol schema.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[cfg_attr(feature = "server", derive(utoipa::ToSchema))]
pub struct JsonRpcError {
    pub code: i32,
    pub message: String,
    /// Structured details, e.g. the `supported` and `requested` versions of
    /// an unsupported-protocol-version error.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "server", schema(value_type = Option<serde_json::Value>))]
    pub data: Option<serde_json::Value>,
}

impl JsonRpcError {
    /// Invalid JSON was received.
    pub const PARSE_ERROR: i32 = -32700;
    /// The message isn't a valid JSON-RPC request.
    pub const INVALID_REQUEST: i32 = -32600;
    /// The method doesn't exist or isn't served.
    pub const METHOD_NOT_FOUND: i32 = -32601;
    /// Invalid method parameters, an unknown tool or prompt, a missing
    /// per-request `_meta` field, and (since 2026-07-28) a resource that
    /// doesn't exist.
    pub const INVALID_PARAMS: i32 = -32602;
    /// An internal error.
    pub const INTERNAL_ERROR: i32 = -32603;
    /// Streamable HTTP: the `MCP-Protocol-Version`, `Mcp-Method` or
    /// `Mcp-Name` header is missing, malformed or disagrees with the body
    /// (2026-07-28, `HeaderMismatch`).
    pub const HEADER_MISMATCH: i32 = -32020;
    /// The request needs a client capability the client didn't declare in
    /// its per-request `_meta` (2026-07-28,
    /// `MissingRequiredClientCapability`).
    pub const MISSING_REQUIRED_CLIENT_CAPABILITY: i32 = -32021;
    /// The request's protocol version isn't supported (2026-07-28,
    /// `UnsupportedProtocolVersion`).
    pub const UNSUPPORTED_PROTOCOL_VERSION: i32 = -32022;

    /// An error with `code` and `message` and no `data`.
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    /// The same error with `data` set.
    pub fn with_data(mut self, data: serde_json::Value) -> Self {
        self.data = Some(data);
        self
    }

    /// `-32602`, invalid params.
    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(Self::INVALID_PARAMS, message)
    }

    /// `-32601`, `Method not found: {method}`.
    pub fn method_not_found(method: &str) -> Self {
        Self::new(
            Self::METHOD_NOT_FOUND,
            format!("Method not found: {method}"),
        )
    }

    /// `-32603`, internal error.
    pub fn internal_error(message: impl Into<String>) -> Self {
        Self::new(Self::INTERNAL_ERROR, message)
    }

    /// Resource not found, as protocol revision 2026-07-28 reports it:
    /// `-32602` with `data.uri`. (2025-11-25 and earlier used `-32002`.)
    pub fn resource_not_found(uri: &str) -> Self {
        Self::invalid_params("Resource not found").with_data(serde_json::json!({ "uri": uri }))
    }

    /// `HeaderMismatch` (`-32020`): `detail` says which header and why.
    /// Over HTTP the response status is `400 Bad Request`.
    pub fn header_mismatch(detail: impl AsRef<str>) -> Self {
        Self::new(
            Self::HEADER_MISMATCH,
            format!("Header mismatch: {}", detail.as_ref()),
        )
    }

    /// `MissingRequiredClientCapability` (`-32021`). `required` is a
    /// `ClientCapabilities` object naming the missing capabilities, e.g.
    /// `{"elicitation": {}}`; it becomes `data.requiredCapabilities`. Over
    /// HTTP the response status is `400 Bad Request`.
    pub fn missing_required_client_capability(required: serde_json::Value) -> Self {
        let names = required
            .as_object()
            .map(|caps| caps.keys().cloned().collect::<Vec<_>>().join(", "))
            .unwrap_or_default();
        Self::new(
            Self::MISSING_REQUIRED_CLIENT_CAPABILITY,
            format!("This request requires client capabilities that weren't declared: {names}"),
        )
        .with_data(serde_json::json!({ "requiredCapabilities": required }))
    }

    /// `UnsupportedProtocolVersion` (`-32022`) with `data.supported` (the
    /// versions the server supports) and `data.requested`. Over HTTP the
    /// response status is `400 Bad Request`.
    pub fn unsupported_protocol_version(requested: &str, supported: &[&str]) -> Self {
        Self::new(
            Self::UNSUPPORTED_PROTOCOL_VERSION,
            "Unsupported protocol version",
        )
        .with_data(serde_json::json!({ "supported": supported, "requested": requested }))
    }
}

pub fn success_response(request: &JsonRpcRequest, result: serde_json::Value) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0".to_string(),
        id: request.id.clone(),
        result: Some(result),
        error: None,
    }
}

pub fn error_response(request: &JsonRpcRequest, code: i32, message: &str) -> JsonRpcResponse {
    error_response_with(request, JsonRpcError::new(code, message))
}

/// An error response carrying `error` (with its `data`, if any).
pub fn error_response_with(request: &JsonRpcRequest, error: JsonRpcError) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0".to_string(),
        id: request.id.clone(),
        result: None,
        error: Some(error),
    }
}

pub fn method_not_found(request: &JsonRpcRequest) -> JsonRpcResponse {
    error_response_with(request, JsonRpcError::method_not_found(&request.method))
}
