//! Tests for `mcp::revision`, built from the 2026-07-28 specification's
//! example messages (`schema/2026-07-28/examples/` in
//! modelcontextprotocol/modelcontextprotocol) where one exists.

use http::{HeaderMap, StatusCode};
use serde_json::{json, Value};

use super::*;

/// `_meta` of the spec's example requests (`DiscoverRequest`,
/// `ListToolsRequest`, ...).
fn example_meta() -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientInfo": { "name": "ExampleClient", "version": "1.0.0" },
        "io.modelcontextprotocol/clientCapabilities": {}
    })
}

fn with_meta(meta: Value) -> Value {
    json!({ "_meta": meta })
}

fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (name, value) in pairs {
        map.append(
            http::header::HeaderName::from_bytes(name.as_bytes()).unwrap(),
            value.parse().unwrap(),
        );
    }
    map
}

/// The headers a conforming client sends with a 2026-07-28 request.
fn modern_headers(method: &str) -> HeaderMap {
    headers(&[
        ("MCP-Protocol-Version", "2026-07-28"),
        ("Mcp-Method", method),
    ])
}

fn rejection(result: Result<Era, Rejection>) -> Rejection {
    match result {
        Err(r) => r,
        Ok(era) => panic!("expected a rejection, got {era:?}"),
    }
}

fn modern(result: Result<Era, Rejection>) -> RequestMeta {
    match result {
        Ok(Era::Modern(meta)) => meta,
        other => panic!("expected a 2026-07-28 request, got {other:?}"),
    }
}

// --- RequestMeta ---------------------------------------------------------

#[test]
fn parses_the_spec_example_meta() {
    let meta = RequestMeta::parse(&with_meta(example_meta())).unwrap();
    assert_eq!(meta.protocol_version, "2026-07-28");
    assert!(meta.client_capabilities.is_empty());
    let info = meta.client_info.unwrap();
    assert_eq!(
        (info.name.as_str(), info.version.as_str()),
        ("ExampleClient", "1.0.0")
    );
    assert_eq!(meta.log_level, None);
}

#[test]
fn client_info_is_optional_but_capabilities_are_required() {
    let mut meta = example_meta();
    meta.as_object_mut().unwrap().remove(META_CLIENT_INFO);
    assert!(RequestMeta::parse(&with_meta(meta))
        .unwrap()
        .client_info
        .is_none());

    let mut meta = example_meta();
    meta.as_object_mut()
        .unwrap()
        .remove(META_CLIENT_CAPABILITIES);
    let err = RequestMeta::parse(&with_meta(meta)).unwrap_err();
    assert_eq!(err.code, JsonRpcError::INVALID_PARAMS);
    assert!(
        err.message.contains(META_CLIENT_CAPABILITIES),
        "{}",
        err.message
    );
}

#[test]
fn malformed_meta_fields_are_invalid_params() {
    for (key, value) in [
        (META_PROTOCOL_VERSION, json!(20260728)),
        (META_CLIENT_CAPABILITIES, json!([])),
        (META_CLIENT_INFO, json!({ "name": "no-version" })),
        (META_LOG_LEVEL, json!("verbose")),
    ] {
        let mut meta = example_meta();
        meta[key] = value;
        let err = RequestMeta::parse(&with_meta(meta)).unwrap_err();
        assert_eq!(err.code, JsonRpcError::INVALID_PARAMS, "{key}");
        assert!(err.message.contains(key), "{key}: {}", err.message);
    }
    let mut meta = example_meta();
    meta[META_LOG_LEVEL] = json!("warning");
    assert_eq!(
        RequestMeta::parse(&with_meta(meta))
            .unwrap()
            .log_level
            .as_deref(),
        Some("warning")
    );
}

// --- classify_request without headers (stdio) ----------------------------

#[test]
fn requests_without_the_version_key_are_2025_11_25() {
    for (method, params) in [
        ("tools/list", json!({})),
        ("tools/list", Value::Null),
        ("ping", json!({})),
        // A 2025-11-25 `_meta` (progress token, trace context) isn't a claim.
        (
            "tools/call",
            json!({"name": "list_pods", "_meta": {"progressToken": 1}}),
        ),
        (
            "initialize",
            json!({"protocolVersion": "2025-11-25", "capabilities": {},
                   "clientInfo": {"name": "ExampleClient", "version": "1.0.0"}}),
        ),
    ] {
        assert_eq!(
            classify_request(method, &params, None),
            Ok(Era::Legacy),
            "{method}"
        );
    }
}

#[test]
fn the_spec_example_requests_are_2026_07_28() {
    for method in [
        "server/discover",
        "tools/list",
        "prompts/list",
        "resources/list",
        "resources/templates/list",
    ] {
        let meta = modern(classify_request(method, &with_meta(example_meta()), None));
        assert_eq!(meta.protocol_version, "2026-07-28");
    }
}

#[test]
fn unsupported_version_matches_the_spec_example() {
    // examples/UnsupportedProtocolVersionError/unsupported-version.json
    let mut meta = example_meta();
    meta[META_PROTOCOL_VERSION] = json!("1900-01-01");
    let r = rejection(classify_request("server/discover", &with_meta(meta), None));
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        serde_json::to_value(&r.error).unwrap(),
        json!({
            "code": -32022,
            "message": "Unsupported protocol version",
            "data": { "supported": ["2026-07-28", "2025-11-25"], "requested": "1900-01-01" }
        })
    );
}

#[test]
fn a_handshake_version_in_meta_is_unsupported_with_a_hint() {
    let mut meta = example_meta();
    meta[META_PROTOCOL_VERSION] = json!("2025-11-25");
    let r = rejection(classify_request("tools/list", &with_meta(meta), None));
    assert_eq!(r.error.code, JsonRpcError::UNSUPPORTED_PROTOCOL_VERSION);
    assert!(
        r.error.message.contains("initialize"),
        "{}",
        r.error.message
    );
    assert_eq!(r.error.data.unwrap()["requested"], "2025-11-25");
}

#[test]
fn server_discover_needs_meta() {
    let r = rejection(classify_request("server/discover", &json!({}), None));
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(r.error.code, JsonRpcError::INVALID_PARAMS);
    assert!(r.error.message.contains("_meta"), "{}", r.error.message);
}

#[test]
fn a_claim_with_a_missing_field_is_invalid_params_not_legacy() {
    let mut meta = example_meta();
    meta.as_object_mut()
        .unwrap()
        .remove(META_CLIENT_CAPABILITIES);
    let r = rejection(classify_request("tools/list", &with_meta(meta), None));
    assert_eq!(
        (r.status, r.error.code),
        (StatusCode::BAD_REQUEST, JsonRpcError::INVALID_PARAMS)
    );
}

#[test]
fn initialize_is_the_handshake_unless_it_carries_a_valid_2026_claim() {
    // A valid 2026-07-28 claim makes it a 2026-07-28 request, which then gets
    // method not found from the dispatcher.
    let params = json!({"protocolVersion": "2025-11-25", "_meta": example_meta()});
    modern(classify_request("initialize", &params, None));
    // A claim naming a handshake revision, or a malformed one, stays legacy.
    let mut meta = example_meta();
    meta[META_PROTOCOL_VERSION] = json!("2025-11-25");
    let params = json!({"protocolVersion": "2025-11-25", "_meta": meta});
    assert_eq!(
        classify_request("initialize", &params, None),
        Ok(Era::Legacy)
    );
    let params = json!({"_meta": {META_PROTOCOL_VERSION: "2026-07-28"}});
    assert_eq!(
        classify_request("initialize", &params, None),
        Ok(Era::Legacy)
    );
}

// --- classify_request with Streamable HTTP headers ------------------------

#[test]
fn conforming_http_requests_pass() {
    for method in ["server/discover", "tools/list"] {
        modern(classify_request(
            method,
            &with_meta(example_meta()),
            Some(&modern_headers(method)),
        ));
    }
    // examples/CallToolRequest with the spec's tools/call headers.
    let params = json!({"_meta": example_meta(), "name": "get_weather",
                        "arguments": {"location": "New York"}});
    let mut h = modern_headers("tools/call");
    h.insert("mcp-name", "get_weather".parse().unwrap());
    modern(classify_request("tools/call", &params, Some(&h)));
}

#[test]
fn version_header_disagreeing_with_meta_is_header_mismatch() {
    // The conformance suite's case: an unknown body version with the 2026-07-28
    // header is a mismatch, not an unsupported version.
    let mut meta = example_meta();
    meta[META_PROTOCOL_VERSION] = json!("v999.0.0");
    let r = rejection(classify_request(
        "server/discover",
        &with_meta(meta.clone()),
        Some(&modern_headers("server/discover")),
    ));
    assert_eq!(
        (r.status, r.error.code),
        (StatusCode::BAD_REQUEST, JsonRpcError::HEADER_MISMATCH)
    );
    // Header and body agreeing on an unknown version: unsupported.
    let h = headers(&[
        ("mcp-protocol-version", "v999.0.0"),
        ("mcp-method", "server/discover"),
    ]);
    let r = rejection(classify_request(
        "server/discover",
        &with_meta(meta),
        Some(&h),
    ));
    assert_eq!(
        (r.status, r.error.code),
        (
            StatusCode::BAD_REQUEST,
            JsonRpcError::UNSUPPORTED_PROTOCOL_VERSION
        )
    );
    assert_eq!(r.error.data.unwrap()["requested"], "v999.0.0");
}

#[test]
fn missing_or_wrong_standard_headers_are_header_mismatch() {
    let params = with_meta(example_meta());
    for (case, h) in [
        ("no headers", HeaderMap::new()),
        ("no version", headers(&[("mcp-method", "tools/list")])),
        (
            "no method",
            headers(&[("mcp-protocol-version", "2026-07-28")]),
        ),
        ("wrong method", modern_headers("prompts/list")),
        ("method case", modern_headers("TOOLS/LIST")),
        (
            "repeated version",
            headers(&[
                ("mcp-protocol-version", "2026-07-28"),
                ("mcp-protocol-version", "2026-07-28"),
                ("mcp-method", "tools/list"),
            ]),
        ),
    ] {
        let r = rejection(classify_request("tools/list", &params, Some(&h)));
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{case}");
        assert_eq!(r.error.code, JsonRpcError::HEADER_MISMATCH, "{case}");
    }
}

#[test]
fn mcp_name_is_checked_for_tools_call() {
    let params = json!({"_meta": example_meta(), "name": "list_pods", "arguments": {}});
    // Missing.
    let r = rejection(classify_request(
        "tools/call",
        &params,
        Some(&modern_headers("tools/call")),
    ));
    assert_eq!(r.error.code, JsonRpcError::HEADER_MISMATCH);
    // Wrong.
    let mut h = modern_headers("tools/call");
    h.insert("mcp-name", "wrong_tool_name".parse().unwrap());
    let r = rejection(classify_request("tools/call", &params, Some(&h)));
    assert_eq!(r.error.code, JsonRpcError::HEADER_MISMATCH);
    // Surrounding whitespace is not part of the value.
    let mut h = modern_headers("tools/call");
    h.insert("mcp-name", "  list_pods  ".parse().unwrap());
    modern(classify_request("tools/call", &params, Some(&h)));
}

#[test]
fn a_2026_header_without_a_claim_is_invalid_params() {
    for params in [json!({}), json!({"_meta": {META_CLIENT_CAPABILITIES: {}}})] {
        let r = rejection(classify_request(
            "server/discover",
            &params,
            Some(&modern_headers("server/discover")),
        ));
        assert_eq!(
            (r.status, r.error.code),
            (StatusCode::BAD_REQUEST, JsonRpcError::INVALID_PARAMS)
        );
        assert!(
            r.error.message.contains(META_PROTOCOL_VERSION),
            "{}",
            r.error.message
        );
    }
}

#[test]
fn malformed_meta_wins_over_header_checks() {
    let mut meta = example_meta();
    meta.as_object_mut()
        .unwrap()
        .remove(META_CLIENT_CAPABILITIES);
    let r = rejection(classify_request(
        "tools/list",
        &with_meta(meta),
        Some(&modern_headers("prompts/list")),
    ));
    assert_eq!(r.error.code, JsonRpcError::INVALID_PARAMS);
}

#[test]
fn legacy_requests_are_never_header_checked() {
    let garbage = headers(&[
        ("mcp-protocol-version", "2025-11-25"),
        ("mcp-method", "something/else"),
        ("mcp-method", "twice"),
        ("mcp-name", "=?base64?###?="),
    ]);
    for method in ["tools/list", "tools/call", "ping"] {
        assert_eq!(
            classify_request(method, &json!({"name": "x"}), Some(&garbage)),
            Ok(Era::Legacy),
            "{method}"
        );
    }
    // No version header at all (2025-03-26 clients).
    assert_eq!(
        classify_request("tools/list", &json!({}), Some(&HeaderMap::new())),
        Ok(Era::Legacy)
    );
}

#[test]
fn initialize_with_a_2026_header_is_header_mismatch() {
    let params = json!({"protocolVersion": "2025-11-25", "capabilities": {}});
    let r = rejection(classify_request(
        "initialize",
        &params,
        Some(&modern_headers("initialize")),
    ));
    assert_eq!(r.error.code, JsonRpcError::HEADER_MISMATCH);
    let h = headers(&[("mcp-protocol-version", "2025-11-25")]);
    assert_eq!(
        classify_request("initialize", &params, Some(&h)),
        Ok(Era::Legacy)
    );
}

// --- Result envelope and caching -----------------------------------------

#[test]
fn complete_result_adds_the_2026_fields_and_keeps_existing_ones() {
    let server = Implementation::new("ExampleServer", "1.0.0");
    let result = complete_result(
        json!({"tools": [], "_meta": {"com.example/trace": "x"}}),
        &server,
        Some(CacheHint::public(3_600_000)),
    );
    assert_eq!(
        result,
        json!({
            "tools": [],
            "resultType": "complete",
            "_meta": {
                "com.example/trace": "x",
                "io.modelcontextprotocol/serverInfo": {"name": "ExampleServer", "version": "1.0.0"}
            },
            "ttlMs": 3_600_000,
            "cacheScope": "public"
        })
    );
    // No hints for non-cacheable results; an extension's own resultType stays.
    let result = complete_result(json!({"resultType": "input_required"}), &server, None);
    assert_eq!(result["resultType"], "input_required");
    assert!(result.get("ttlMs").is_none() && result.get("cacheScope").is_none());
    assert_eq!(complete_result(json!(null), &server, None), json!(null));
}

#[test]
fn method_result_into_complete() {
    let server = Implementation::new("s", "1");
    let r = MethodResult::cacheable(json!({"contents": []}), CacheHint::private(0));
    let v = r.into_complete(&server);
    assert_eq!(
        (v["ttlMs"].clone(), v["cacheScope"].clone()),
        (json!(0), json!("private"))
    );
    let v = MethodResult::new(json!({"content": []})).into_complete(&server);
    assert!(v.get("ttlMs").is_none());
}

#[test]
fn cache_defaults_are_safe() {
    assert_eq!(CacheHint::default(), CacheHint::private(0));
    assert_eq!(
        serde_json::to_value(CacheScope::Public).unwrap(),
        json!("public")
    );
    assert_eq!(
        serde_json::to_value(CacheScope::Private).unwrap(),
        json!("private")
    );
    for method in CACHEABLE_METHODS {
        assert!(is_cacheable_method(method));
    }
    assert!(!is_cacheable_method("tools/call"));
}

#[test]
fn discover_result_matches_the_spec_example() {
    // examples/DiscoverResult/server-capabilities-discovery.json
    let spec = json!({
        "resultType": "complete",
        "supportedVersions": ["2026-07-28"],
        "capabilities": { "tools": {}, "resources": {} },
        "_meta": {
            "io.modelcontextprotocol/serverInfo": { "name": "ExampleServer", "version": "1.0.0" }
        },
        "instructions": "This server provides weather and resource utilities. Prefer `get_weather` for forecast lookups.",
        "ttlMs": 3600000,
        "cacheScope": "public"
    });
    let caps = ServerCapabilities::new()
        .with("tools", json!({}))
        .with("resources", json!({}));
    let mut ours = DiscoverResult::new(Implementation::new("ExampleServer", "1.0.0"), &caps)
        .supported_versions(&["2026-07-28"])
        .instructions(spec["instructions"].as_str().unwrap())
        .cache(CacheHint::public(3_600_000))
        .to_json();
    // We always send the (here empty) extensions object.
    assert_eq!(ours["capabilities"]["extensions"], json!({}));
    ours["capabilities"]
        .as_object_mut()
        .unwrap()
        .remove("extensions");
    assert_eq!(ours, spec);
}

#[test]
fn discover_defaults() {
    let result =
        DiscoverResult::new(Implementation::new("s", "1"), &ServerCapabilities::new()).to_json();
    assert_eq!(
        result["supportedVersions"],
        json!(SUPPORTED_PROTOCOL_VERSIONS)
    );
    assert_eq!(
        (result["ttlMs"].clone(), result["cacheScope"].clone()),
        (json!(0), json!("private"))
    );
    assert!(result.get("instructions").is_none());
}

#[test]
fn capabilities_render_per_revision() {
    let caps = ServerCapabilities::new()
        .with("tools", json!({}))
        .with("resources", json!({}))
        .with("prompts", json!({}));
    // Exactly what the initialize result has always had.
    assert_eq!(
        caps.to_initialize_json(),
        json!({"tools": {}, "resources": {}, "prompts": {}})
    );
    assert_eq!(caps.to_discover_json()["extensions"], json!({}));
    let caps = caps.with_extension(
        "io.modelcontextprotocol/skills",
        json!({"directoryRead": false}),
    );
    for rendered in [caps.to_initialize_json(), caps.to_discover_json()] {
        assert_eq!(
            rendered["extensions"],
            json!({"io.modelcontextprotocol/skills": {"directoryRead": false}})
        );
    }
}

// --- Error constructors against the spec examples -------------------------

#[test]
fn error_constructors_match_the_spec_examples() {
    // examples/HeaderMismatchError/header-mismatch.json
    assert_eq!(
        serde_json::to_value(JsonRpcError::header_mismatch(
            "Mcp-Name header value 'foo' does not match body value 'bar'"
        ))
        .unwrap(),
        json!({"code": -32020, "message": "Header mismatch: Mcp-Name header value 'foo' does not match body value 'bar'"})
    );
    // examples/MissingRequiredClientCapabilityError: the data shape.
    let err = JsonRpcError::missing_required_client_capability(json!({"elicitation": {}}));
    assert_eq!(err.code, -32021);
    assert_eq!(
        err.data,
        Some(json!({"requiredCapabilities": {"elicitation": {}}}))
    );
    assert!(err.message.contains("elicitation"), "{}", err.message);
    // server/resources "Error Handling".
    assert_eq!(
        serde_json::to_value(JsonRpcError::resource_not_found("file:///nonexistent.txt")).unwrap(),
        json!({"code": -32602, "message": "Resource not found", "data": {"uri": "file:///nonexistent.txt"}})
    );
    // examples/InvalidParamsError/unknown-tool.json: no data member.
    assert_eq!(
        serde_json::to_value(JsonRpcError::invalid_params(
            "Unknown tool: invalid_tool_name"
        ))
        .unwrap(),
        json!({"code": -32602, "message": "Unknown tool: invalid_tool_name"})
    );
    assert_eq!(JsonRpcError::method_not_found("ping").code, -32601);
    assert_eq!(JsonRpcError::internal_error("x").code, -32603);
}
