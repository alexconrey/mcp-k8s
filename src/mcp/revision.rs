//! MCP protocol revisions: 2026-07-28 alongside 2025-11-25.
//!
//! The two revisions differ in how a client opens:
//!
//! - **2025-11-25** (the spec calls it *legacy*): an `initialize` handshake
//!   negotiates the version and capabilities once per connection.
//! - **2026-07-28** (*modern*): there is no handshake. Every request carries
//!   its protocol version, client capabilities and client info in
//!   `params._meta` ([`META_PROTOCOL_VERSION`] and friends), and is served on
//!   its own, statelessly. Every result has `resultType`, cacheable results
//!   have `ttlMs` and `cacheScope`, and the server identifies itself in the
//!   result's `_meta` ([`META_SERVER_INFO`]).
//!
//! A server that speaks both decides per request with [`classify_request`]: a
//! request whose `_meta` carries the protocol version key is served the
//! 2026-07-28 way, everything else the 2025-11-25 way, `initialize` included
//! (unless it carries a valid 2026-07-28 `_meta`).
//!
//! # Serving both revisions (e.g. deckwatch)
//!
//! ```
//! use mcp_k8s::mcp::revision::{self, CacheHint, Era, Implementation, ServerCapabilities};
//! use mcp_k8s::mcp::streamable_http;
//! use serde_json::{json, Value};
//!
//! # fn legacy_dispatch(_m: &str, _p: &Value) -> Value { json!({}) }
//! /// The JSON-RPC response for one request, and its HTTP status.
//! fn serve(id: Value, method: &str, params: &Value, headers: Option<&http::HeaderMap>) -> (u16, Value) {
//!     let server = Implementation::new("my-server", "1.0.0");
//!     let caps = ServerCapabilities::new().with("tools", json!({}));
//!     // Pass the HTTP headers (None on stdio) to get the Streamable HTTP checks.
//!     let meta = match revision::classify_request(method, params, headers) {
//!         Ok(Era::Legacy) => {
//!             // 2025-11-25: dispatch exactly as before, including `initialize`.
//!             return (200, json!({"jsonrpc": "2.0", "id": id, "result": legacy_dispatch(method, params)}));
//!         }
//!         Ok(Era::Modern(meta)) => meta,
//!         Err(rejection) => {
//!             return (rejection.status.as_u16(), json!({"jsonrpc": "2.0", "id": id, "error": rejection.error}));
//!         }
//!     };
//!     // `meta.client_capabilities` and `meta.client_info` describe this request only.
//!     let _ = meta;
//!     let result = match method {
//!         "server/discover" => revision::DiscoverResult::new(server, &caps)
//!             .instructions("How to use this server.")
//!             .cache(CacheHint::public(300_000))
//!             .to_json(),
//!         "tools/list" => revision::complete_result(
//!             json!({"tools": []}),
//!             &server,
//!             Some(CacheHint::public(300_000)),
//!         ),
//!         _ => {
//!             let error = mcp_k8s::mcp::JsonRpcError::method_not_found(method);
//!             let status = streamable_http::status_for_error(error.code).as_u16(); // 404
//!             return (status, json!({"jsonrpc": "2.0", "id": id, "error": error}));
//!         }
//!     };
//!     (200, json!({"jsonrpc": "2.0", "id": id, "result": result}))
//! }
//! # let (status, _) = serve(json!(1), "tools/list", &json!({}), None);
//! # assert_eq!(status, 200);
//! ```

use http::{HeaderMap, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::mcp::protocol::JsonRpcError;
use crate::mcp::streamable_http::StandardHeaders;

/// The newest protocol revision served.
pub const LATEST_PROTOCOL_VERSION: &str = "2026-07-28";
/// The handshake revision served to clients that send `initialize`, whatever
/// version they ask for.
pub const LEGACY_PROTOCOL_VERSION: &str = "2025-11-25";
/// Revisions served through per-request `_meta`.
pub const MODERN_PROTOCOL_VERSIONS: &[&str] = &[LATEST_PROTOCOL_VERSION];
/// Every supported revision, newest first: `server/discover`'s
/// `supportedVersions` and the `supported` list of an
/// unsupported-protocol-version error. 2025-11-25 is reached through
/// `initialize`, not through `_meta`.
pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] =
    &[LATEST_PROTOCOL_VERSION, LEGACY_PROTOCOL_VERSION];

/// `_meta` key: the request's protocol version (required on 2026-07-28).
pub const META_PROTOCOL_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
/// `_meta` key: the client's name and version (optional).
pub const META_CLIENT_INFO: &str = "io.modelcontextprotocol/clientInfo";
/// `_meta` key: the client's capabilities for this request (required).
pub const META_CLIENT_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
/// `_meta` key: the log level the client wants for this request (optional;
/// without it the server sends no `notifications/message`).
pub const META_LOG_LEVEL: &str = "io.modelcontextprotocol/logLevel";
/// Result `_meta` key: the server's name and version.
pub const META_SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";
/// Notification `_meta` key: the `subscriptions/listen` request a
/// notification belongs to.
pub const META_SUBSCRIPTION_ID: &str = "io.modelcontextprotocol/subscriptionId";

/// The values of [`META_LOG_LEVEL`] (RFC 5424 severities).
pub const LOG_LEVELS: &[&str] = &[
    "debug",
    "info",
    "notice",
    "warning",
    "error",
    "critical",
    "alert",
    "emergency",
];

/// Methods whose 2026-07-28 results must carry `ttlMs` and `cacheScope`.
/// Extensions define their own (the Skills extension's `skills/list`, for
/// example).
pub const CACHEABLE_METHODS: &[&str] = &[
    "server/discover",
    "tools/list",
    "prompts/list",
    "resources/list",
    "resources/templates/list",
    "resources/read",
];

/// Whether `version` is served through per-request `_meta`.
pub fn is_modern_version(version: &str) -> bool {
    MODERN_PROTOCOL_VERSIONS.contains(&version)
}

/// Whether `method`'s 2026-07-28 result must carry caching hints.
pub fn is_cacheable_method(method: &str) -> bool {
    CACHEABLE_METHODS.contains(&method)
}

/// Whether `params._meta` carries [`META_PROTOCOL_VERSION`]: the marker of a
/// 2026-07-28 message, valid or not. 2025-11-25 traffic never uses the key.
pub fn has_modern_envelope(params: &Value) -> bool {
    params
        .get("_meta")
        .and_then(Value::as_object)
        .is_some_and(|meta| meta.contains_key(META_PROTOCOL_VERSION))
}

/// Which revision serves a request.
#[derive(Clone, Debug, PartialEq)]
pub enum Era {
    /// 2025-11-25 (or earlier): the `initialize` handshake and connection
    /// state. Serve the request as before.
    Legacy,
    /// 2026-07-28: stateless, described by its own `_meta`.
    Modern(RequestMeta),
}

/// A request rejected before dispatch: the JSON-RPC error to send, and the
/// HTTP status to send it with on Streamable HTTP (stdio ignores it).
#[derive(Clone, Debug, PartialEq)]
pub struct Rejection {
    pub error: JsonRpcError,
    pub status: StatusCode,
}

impl Rejection {
    fn bad_request(error: JsonRpcError) -> Self {
        Self {
            error,
            status: StatusCode::BAD_REQUEST,
        }
    }
}

/// The per-request metadata of a 2026-07-28 request.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct RequestMeta {
    /// [`META_PROTOCOL_VERSION`].
    pub protocol_version: String,
    /// [`META_CLIENT_CAPABILITIES`]: what the client supports for this
    /// request only. Never infer capabilities from other requests.
    pub client_capabilities: Map<String, Value>,
    /// [`META_CLIENT_INFO`], self-reported: fine for display and telemetry,
    /// never for decisions.
    pub client_info: Option<Implementation>,
    /// [`META_LOG_LEVEL`].
    pub log_level: Option<String>,
}

impl RequestMeta {
    /// Read and validate `params._meta`: [`META_PROTOCOL_VERSION`] must be a
    /// string and [`META_CLIENT_CAPABILITIES`] an object; [`META_CLIENT_INFO`]
    /// and [`META_LOG_LEVEL`] are optional but must be well-formed when
    /// present. Any failure is invalid params (`-32602`). It doesn't check
    /// that the version is supported; [`classify_request`] does.
    pub fn parse(params: &Value) -> Result<Self, JsonRpcError> {
        let invalid = |problem: String| {
            JsonRpcError::invalid_params(format!(
                "Invalid _meta for protocol revision {LATEST_PROTOCOL_VERSION}: {problem}"
            ))
        };
        let Some(meta) = params.get("_meta").and_then(Value::as_object) else {
            return Err(invalid("params._meta is missing".to_string()));
        };
        let missing: Vec<&str> = [META_PROTOCOL_VERSION, META_CLIENT_CAPABILITIES]
            .into_iter()
            .filter(|key| !meta.contains_key(*key))
            .collect();
        if !missing.is_empty() {
            return Err(invalid(format!("missing {}", missing.join(", "))));
        }
        let protocol_version = meta[META_PROTOCOL_VERSION]
            .as_str()
            .ok_or_else(|| invalid(format!("{META_PROTOCOL_VERSION} must be a string")))?
            .to_string();
        let client_capabilities = meta[META_CLIENT_CAPABILITIES]
            .as_object()
            .ok_or_else(|| invalid(format!("{META_CLIENT_CAPABILITIES} must be an object")))?
            .clone();
        let client_info = match meta.get(META_CLIENT_INFO) {
            None => None,
            Some(info) => Some(
                serde_json::from_value::<Implementation>(info.clone()).map_err(|_| {
                    invalid(format!(
                        "{META_CLIENT_INFO} must be an object with string name and version"
                    ))
                })?,
            ),
        };
        let log_level = match meta.get(META_LOG_LEVEL) {
            None => None,
            Some(level) => Some(
                level
                    .as_str()
                    .filter(|l| LOG_LEVELS.contains(l))
                    .ok_or_else(|| {
                        invalid(format!(
                            "{META_LOG_LEVEL} must be one of {}",
                            LOG_LEVELS.join(", ")
                        ))
                    })?
                    .to_string(),
            ),
        };
        Ok(Self {
            protocol_version,
            client_capabilities,
            client_info,
            log_level,
        })
    }
}

/// Decide which revision serves a request, or reject it.
///
/// Pass `headers` for Streamable HTTP (they're cross-checked against the
/// body), `None` for stdio. Notifications aren't requests: don't classify
/// them; accept and drop the ones you don't handle.
///
/// The checks, first failure wins (the order of the reference SDKs and the
/// MCP conformance suite):
///
/// 1. `initialize` without a valid 2026-07-28 `_meta` is the 2025-11-25
///    handshake: [`Era::Legacy`], unless `MCP-Protocol-Version` names a
///    2026-07-28 version (`HeaderMismatch`).
/// 2. Without [`META_PROTOCOL_VERSION`] in `_meta`, the request is
///    [`Era::Legacy`], unless `MCP-Protocol-Version` names a 2026-07-28
///    version or the method is `server/discover` (invalid params, `400`).
/// 3. Malformed `_meta` (see [`RequestMeta::parse`]): invalid params, `400`.
/// 4. An `MCP-Protocol-Version` or `Mcp-Method` header that disagrees with
///    the body: `HeaderMismatch`, `400`.
/// 5. A version outside [`MODERN_PROTOCOL_VERSIONS`]:
///    `UnsupportedProtocolVersion` listing [`SUPPORTED_PROTOCOL_VERSIONS`],
///    `400`.
/// 6. A missing `MCP-Protocol-Version` or `Mcp-Method` header, or an
///    `Mcp-Name` header that's missing, malformed or disagrees with the body:
///    `HeaderMismatch`, `400`.
///
/// Method existence isn't checked here: an unknown method is the
/// dispatcher's `-32601`, which Streamable HTTP sends with `404`
/// ([`crate::mcp::streamable_http::status_for_error`]).
pub fn classify_request(
    method: &str,
    params: &Value,
    headers: Option<&HeaderMap>,
) -> Result<Era, Rejection> {
    let headers = headers.map(StandardHeaders::read);
    let header_version = headers.as_ref().and_then(|h| h.version.value());
    let header_names_modern = header_version.is_some_and(is_modern_version);

    if method == "initialize" && !carries_valid_modern_claim(params) {
        if let (true, Some(version)) = (header_names_modern, header_version) {
            return Err(Rejection::bad_request(JsonRpcError::header_mismatch(format!(
                "initialize is the {LEGACY_PROTOCOL_VERSION} handshake, but the MCP-Protocol-Version header names {version}"
            ))));
        }
        return Ok(Era::Legacy);
    }

    if !has_modern_envelope(params) {
        if header_names_modern || method == "server/discover" {
            let meta = params.get("_meta").and_then(Value::as_object);
            let missing = [META_PROTOCOL_VERSION, META_CLIENT_CAPABILITIES]
                .into_iter()
                .filter(|key| !meta.is_some_and(|m| m.contains_key(*key)))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(Rejection::bad_request(JsonRpcError::invalid_params(
                format!(
                "a {LATEST_PROTOCOL_VERSION} request must carry its protocol version and client \
                 capabilities in params._meta; missing: {missing}"
            ),
            )));
        }
        return Ok(Era::Legacy);
    }

    let meta = RequestMeta::parse(params).map_err(Rejection::bad_request)?;
    if let Some(headers) = &headers {
        headers
            .check_present(&meta.protocol_version, method)
            .map_err(Rejection::bad_request)?;
    }
    if !is_modern_version(&meta.protocol_version) {
        let mut error = JsonRpcError::unsupported_protocol_version(
            &meta.protocol_version,
            SUPPORTED_PROTOCOL_VERSIONS,
        );
        if SUPPORTED_PROTOCOL_VERSIONS.contains(&meta.protocol_version.as_str()) {
            error.message = format!(
                "Unsupported protocol version: {} is served through the initialize handshake, \
                 not per-request _meta",
                meta.protocol_version
            );
        }
        return Err(Rejection::bad_request(error));
    }
    if let Some(headers) = &headers {
        headers
            .check_required(method, params)
            .map_err(Rejection::bad_request)?;
    }
    Ok(Era::Modern(meta))
}

/// Whether `params._meta` is a valid 2026-07-28 `_meta` naming a supported
/// revision. Only such a request turns `initialize` into a 2026-07-28 request
/// (which then gets method not found).
fn carries_valid_modern_claim(params: &Value) -> bool {
    has_modern_envelope(params)
        && RequestMeta::parse(params).is_ok_and(|meta| is_modern_version(&meta.protocol_version))
}

/// The software behind a client or server (`clientInfo`, `serverInfo`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Implementation {
    pub name: String,
    pub version: String,
    /// A display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(
        default,
        rename = "websiteUrl",
        skip_serializing_if = "Option::is_none"
    )]
    pub website_url: Option<String>,
}

impl Implementation {
    /// `name` and `version`, nothing else.
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            version: version.into(),
            title: None,
            description: None,
            website_url: None,
        }
    }

    /// The same, with a display name.
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// The same, with a description.
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }
}

/// Who may reuse a cached result (`cacheScope`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CacheScope {
    /// The same for every caller: shared caches may serve it to anyone.
    Public,
    /// Depends on the caller: reuse only within the same authorization
    /// context.
    #[default]
    Private,
}

impl CacheScope {
    /// `"public"` or `"private"`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Private => "private",
        }
    }
}

/// The caching hints of a cacheable result: `ttlMs` (how long the client may
/// consider it fresh) and `cacheScope`. The default, `ttlMs: 0` and
/// `private`, means "don't reuse": correct for anything, if not efficient.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheHint {
    pub ttl_ms: u64,
    pub scope: CacheScope,
}

impl CacheHint {
    /// Fresh for `ttl_ms`, the same for every caller.
    pub const fn public(ttl_ms: u64) -> Self {
        Self {
            ttl_ms,
            scope: CacheScope::Public,
        }
    }

    /// Fresh for `ttl_ms`, specific to the caller.
    pub const fn private(ttl_ms: u64) -> Self {
        Self {
            ttl_ms,
            scope: CacheScope::Private,
        }
    }
}

/// A handler's result before the revision envelope: the result object, and
/// its caching hints if it's cacheable. On 2025-11-25 only `result` is sent.
#[derive(Clone, Debug, PartialEq)]
pub struct MethodResult {
    pub result: Value,
    pub cache: Option<CacheHint>,
}

impl MethodResult {
    /// A result with no caching hints.
    pub fn new(result: Value) -> Self {
        Self {
            result,
            cache: None,
        }
    }

    /// A cacheable result.
    pub fn cacheable(result: Value, cache: CacheHint) -> Self {
        Self {
            result,
            cache: Some(cache),
        }
    }

    /// The 2026-07-28 form of the result ([`complete_result`]).
    pub fn into_complete(self, server_info: &Implementation) -> Value {
        complete_result(self.result, server_info, self.cache)
    }
}

/// Finish a result object for a 2026-07-28 request: add `resultType:
/// "complete"`, the server's identity under `_meta`'s [`META_SERVER_INFO`],
/// and `ttlMs`/`cacheScope` when `cache` is given (give it for every method
/// in [`CACHEABLE_METHODS`]). Fields the result already has are kept. A
/// non-object result is returned unchanged.
pub fn complete_result(
    mut result: Value,
    server_info: &Implementation,
    cache: Option<CacheHint>,
) -> Value {
    let Some(map) = result.as_object_mut() else {
        return result;
    };
    map.entry("resultType").or_insert_with(|| json!("complete"));
    if let Some(meta) = map
        .entry("_meta")
        .or_insert_with(|| json!({}))
        .as_object_mut()
    {
        meta.entry(META_SERVER_INFO)
            .or_insert_with(|| json!(server_info));
    }
    if let Some(cache) = cache {
        map.entry("ttlMs").or_insert_with(|| json!(cache.ttl_ms));
        map.entry("cacheScope")
            .or_insert_with(|| json!(cache.scope.as_str()));
    }
    result
}

/// The server capabilities, rendered for `initialize` (2025-11-25) or
/// `server/discover` (2026-07-28).
///
/// ```
/// use mcp_k8s::mcp::revision::ServerCapabilities;
/// use serde_json::json;
///
/// let caps = ServerCapabilities::new()
///     .with("tools", json!({}))
///     .with("resources", json!({}))
///     .with_extension("io.modelcontextprotocol/skills", json!({"directoryRead": true}));
/// assert_eq!(
///     caps.to_discover_json()["extensions"]["io.modelcontextprotocol/skills"]["directoryRead"],
///     true
/// );
/// ```
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ServerCapabilities {
    features: Map<String, Value>,
    extensions: Map<String, Value>,
}

impl ServerCapabilities {
    /// No capabilities.
    pub fn new() -> Self {
        Self::default()
    }

    /// Declare a core capability (`tools`, `resources`, `prompts`,
    /// `completions`, ...) with its settings object, e.g. `json!({})`.
    /// Declare extensions with [`Self::with_extension`].
    pub fn with(mut self, feature: &str, settings: Value) -> Self {
        self.features.insert(feature.to_string(), settings);
        self
    }

    /// Declare an extension under `capabilities.extensions`, by identifier
    /// (`io.modelcontextprotocol/skills`) with its settings object (`{}` for
    /// none).
    pub fn with_extension(mut self, id: &str, settings: Value) -> Self {
        self.extensions.insert(id.to_string(), settings);
        self
    }

    /// The declared extensions.
    pub fn extensions(&self) -> &Map<String, Value> {
        &self.extensions
    }

    /// The `capabilities` of a `server/discover` result. It always has an
    /// `extensions` object, empty if no extension is declared.
    pub fn to_discover_json(&self) -> Value {
        let mut caps = self.features.clone();
        caps.insert(
            "extensions".to_string(),
            Value::Object(self.extensions.clone()),
        );
        Value::Object(caps)
    }

    /// The `capabilities` of an `initialize` result. `extensions` appears
    /// only when an extension is declared, so a server without extensions
    /// answers 2025-11-25 clients exactly as it did before extensions
    /// existed.
    pub fn to_initialize_json(&self) -> Value {
        let mut caps = self.features.clone();
        if !self.extensions.is_empty() {
            caps.insert(
                "extensions".to_string(),
                Value::Object(self.extensions.clone()),
            );
        }
        Value::Object(caps)
    }
}

/// A `server/discover` result.
///
/// ```
/// use mcp_k8s::mcp::revision::{CacheHint, DiscoverResult, Implementation, ServerCapabilities};
/// use serde_json::json;
///
/// let caps = ServerCapabilities::new().with("tools", json!({}));
/// let result = DiscoverResult::new(Implementation::new("my-server", "1.0.0"), &caps)
///     .instructions("Prefer the typed tools.")
///     .cache(CacheHint::public(300_000))
///     .to_json();
/// assert_eq!(result["resultType"], "complete");
/// assert_eq!(result["supportedVersions"], json!(["2026-07-28", "2025-11-25"]));
/// assert_eq!(result["_meta"]["io.modelcontextprotocol/serverInfo"]["name"], "my-server");
/// assert_eq!(result["ttlMs"], 300_000);
/// assert_eq!(result["cacheScope"], "public");
/// ```
#[derive(Clone, Debug, PartialEq)]
pub struct DiscoverResult {
    server_info: Implementation,
    capabilities: Value,
    supported_versions: Vec<String>,
    instructions: Option<String>,
    cache: CacheHint,
}

impl DiscoverResult {
    /// A result for `server_info` with `capabilities`, the
    /// [`SUPPORTED_PROTOCOL_VERSIONS`], no instructions and
    /// [`CacheHint::default()`] (don't reuse). Set [`Self::cache`] when the
    /// result is the same for every caller.
    pub fn new(server_info: Implementation, capabilities: &ServerCapabilities) -> Self {
        Self {
            server_info,
            capabilities: capabilities.to_discover_json(),
            supported_versions: SUPPORTED_PROTOCOL_VERSIONS
                .iter()
                .map(|v| v.to_string())
                .collect(),
            instructions: None,
            cache: CacheHint::default(),
        }
    }

    /// Natural-language guidance for the model: the same text as the
    /// `initialize` result's `instructions`.
    pub fn instructions(mut self, instructions: impl Into<String>) -> Self {
        self.instructions = Some(instructions.into());
        self
    }

    /// Replace the supported versions (newest first).
    pub fn supported_versions(mut self, versions: &[&str]) -> Self {
        self.supported_versions = versions.iter().map(|v| v.to_string()).collect();
        self
    }

    /// The caching hints.
    pub fn cache(mut self, cache: CacheHint) -> Self {
        self.cache = cache;
        self
    }

    /// The result object.
    pub fn to_json(&self) -> Value {
        let mut result = json!({
            "supportedVersions": self.supported_versions,
            "capabilities": self.capabilities,
        });
        if let Some(instructions) = &self.instructions {
            result["instructions"] = json!(instructions);
        }
        complete_result(result, &self.server_info, Some(self.cache))
    }
}

#[cfg(test)]
#[path = "revision_tests.rs"]
mod tests;
