//! Binary: protocol tests. Both MCP revisions, 2026-07-28 and 2025-11-25,
//! through `dispatch`, the HTTP router and the stdio loop. Request bodies come
//! from the specification's example messages (2026-07-28:
//! `schema/2026-07-28/examples/` in modelcontextprotocol/modelcontextprotocol;
//! 2025-11-25: the lifecycle and ping pages).

use futures::future::BoxFuture;
use http::{Request as HttpRequest, Response as HttpResponse};
use kube::client::Body;
use mcp_k8s::mcp::Extension;
use serde_json::{json, Value};
use tower::ServiceExt;

use super::*;

const LATEST: &str = "2026-07-28";

/// A cluster that serves `GET /api/v1/namespaces`, core v1 discovery,
/// the pod `default/web`, a 500 for `default/broken`, and 404 otherwise.
async fn cluster(namespaces: Vec<String>) -> ClusterManager {
    init_test_tracing();
    let (svc, mut handle) = tower_test::mock::pair::<HttpRequest<Body>, HttpResponse<Body>>();
    tokio::spawn(async move {
        while let Some((req, send)) = handle.next_request().await {
            let (status, body) = match req.uri().path() {
                "/api/v1/namespaces" => (
                    200,
                    json!({"apiVersion": "v1", "kind": "NamespaceList", "metadata": {},
                           "items": [{"metadata": {"name": "default"}}]}),
                ),
                "/api/v1" => (
                    200,
                    json!({"kind": "APIResourceList", "apiVersion": "v1", "groupVersion": "v1",
                           "resources": [{"name": "pods", "singularName": "pod", "namespaced": true,
                                          "kind": "Pod", "verbs": ["get", "list"]}]}),
                ),
                "/api/v1/namespaces/default/pods/web" => (
                    200,
                    json!({"apiVersion": "v1", "kind": "Pod",
                           "metadata": {"name": "web", "namespace": "default"}}),
                ),
                "/api/v1/namespaces/default/pods/broken" => (
                    500,
                    json!({"kind": "Status", "apiVersion": "v1", "metadata": {},
                           "status": "Failure", "message": "etcd is down",
                           "reason": "InternalError", "code": 500}),
                ),
                _ => (
                    404,
                    json!({"kind": "Status", "apiVersion": "v1", "metadata": {},
                           "status": "Failure", "message": "not found",
                           "reason": "NotFound", "code": 404}),
                ),
            };
            send.send_response(
                HttpResponse::builder()
                    .status(status)
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&body).unwrap()))
                    .unwrap(),
            );
        }
    });
    let client = K8sClient::new(
        kube::Client::new(svc, "default"),
        namespaces,
        ActionPermissions::default(),
    );
    ClusterManager::new(client, "default".to_string()).await
}

async fn server() -> Server {
    Server::from(cluster(vec![]).await)
}

/// The `_meta` of the spec's example requests.
fn example_meta() -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": LATEST,
        "io.modelcontextprotocol/clientInfo": {"name": "ExampleClient", "version": "1.0.0"},
        "io.modelcontextprotocol/clientCapabilities": {}
    })
}

/// A 2026-07-28 request: `params` plus the example `_meta`.
fn modern(id: Value, method: &str, mut params: Value) -> Value {
    params["_meta"] = example_meta();
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

async fn call(server: &Server, body: Value) -> Reply {
    let request: JsonRpcRequest = serde_json::from_value(body).unwrap();
    dispatch(server, request, &RequestContext::default()).await
}

/// The response of a request that must get one, as JSON.
async fn response(server: &Server, body: Value) -> Value {
    serde_json::to_value(call(server, body).await.response.expect("a response")).unwrap()
}

fn assert_complete(result: &Value) {
    assert_eq!(result["resultType"], "complete", "{result}");
    assert_eq!(
        result["_meta"]["io.modelcontextprotocol/serverInfo"],
        json!({"name": "mcp-k8s", "version": env!("CARGO_PKG_VERSION")}),
        "{result}"
    );
}

fn assert_cache(result: &Value, ttl_ms: u64, scope: &str) {
    assert_eq!(result["ttlMs"], json!(ttl_ms), "{result}");
    assert_eq!(result["cacheScope"], scope, "{result}");
}

// --- 2026-07-28 ---------------------------------------------------------

#[tokio::test]
async fn discover_example() {
    // examples/DiscoverRequest/server-discover-request.json
    let server = server().await;
    let body = json!({
        "jsonrpc": "2.0",
        "id": "discover-1",
        "method": "server/discover",
        "params": {"_meta": example_meta()}
    });
    let resp = response(&server, body).await;
    assert_eq!(resp["id"], "discover-1");
    let result = &resp["result"];
    assert_complete(result);
    assert_cache(result, 300_000, "public");
    assert_eq!(
        result["supportedVersions"],
        json!(["2026-07-28", "2025-11-25"])
    );
    assert_eq!(
        result["capabilities"],
        json!({"tools": {}, "resources": {}, "prompts": {}, "extensions": {
            "io.modelcontextprotocol/skills": {"directoryRead": true}
        }})
    );
    assert_eq!(result["instructions"], mcp_k8s::mcp::SERVER_INSTRUCTIONS);
    // Without extensions, the extensions object is still there.
    let bare = Server::new(cluster(vec![]).await, Extensions::new());
    let resp = response(&bare, modern(json!(2), "server/discover", json!({}))).await;
    assert_eq!(resp["result"]["capabilities"]["extensions"], json!({}));
}

#[tokio::test]
async fn cacheable_list_examples() {
    // examples/List{Tools,Prompts,Resources,ResourceTemplates}Request
    let server = server().await;
    for (method, key) in [
        ("tools/list", "tools"),
        ("prompts/list", "prompts"),
        ("resources/list", "resources"),
        ("resources/templates/list", "resourceTemplates"),
    ] {
        let resp = response(
            &server,
            modern(json!(format!("{method}-example")), method, json!({})),
        )
        .await;
        let result = &resp["result"];
        assert!(result[key].is_array(), "{method}: {result}");
        assert_complete(result);
        assert_cache(result, 300_000, "public");
    }
    let resp = response(&server, modern(json!(1), "tools/list", json!({}))).await;
    let tools = resp["result"]["tools"].as_array().unwrap();
    assert_eq!(
        tools.len(),
        mcp_k8s::mcp::tool_definitions(&ActionPermissions::default()).len()
    );
}

#[tokio::test]
async fn uri_templates_are_listed_as_templates() {
    let server = server().await;
    // resources/list has the skills' SKILL.md files, not the k8s:// templates.
    let resp = response(&server, modern(json!(1), "resources/list", json!({}))).await;
    let uris: Vec<&str> = resp["result"]["resources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["uri"].as_str().unwrap())
        .collect();
    assert_eq!(
        uris,
        [
            "skill://safe-rollout/SKILL.md",
            "skill://troubleshoot-workload/SKILL.md"
        ]
    );
    let resp = response(
        &server,
        modern(json!(2), "resources/templates/list", json!({})),
    )
    .await;
    let templates = resp["result"]["resourceTemplates"].as_array().unwrap();
    assert_eq!(templates.len(), RESOURCE_TEMPLATES.len());
    assert_eq!(
        templates[0],
        json!({"uriTemplate": "k8s://{namespace}/pods/{name}", "name": "Kubernetes Pod",
               "mimeType": "application/json"})
    );
}

#[tokio::test]
async fn read_resource_results_and_errors() {
    let server = server().await;
    let resp = response(
        &server,
        modern(
            json!("read-resource-example"),
            "resources/read",
            json!({"uri": "k8s://default/pods/web"}),
        ),
    )
    .await;
    let result = &resp["result"];
    assert_complete(result);
    assert_cache(result, 0, "private");
    assert_eq!(result["contents"][0]["uri"], "k8s://default/pods/web");
    assert!(result["contents"][0]["text"]
        .as_str()
        .unwrap()
        .contains("\"web\""));

    // examples/ReadResourceRequest names a file:// URI this server doesn't
    // serve: resource not found, with the spec's error shape.
    for uri in ["file:///project/src/main.rs", "k8s://default/pods/missing"] {
        let resp = response(
            &server,
            modern(json!(5), "resources/read", json!({"uri": uri})),
        )
        .await;
        assert_eq!(
            resp["error"],
            json!({"code": -32602, "message": "Resource not found", "data": {"uri": uri}}),
            "{uri}"
        );
    }
    // A URI that can't name a resource is invalid params too.
    let resp = response(
        &server,
        modern(
            json!(6),
            "resources/read",
            json!({"uri": "k8s://default/widgets/x"}),
        ),
    )
    .await;
    assert_eq!(resp["error"]["code"], -32602);
    assert_eq!(resp["error"]["data"]["uri"], "k8s://default/widgets/x");
    // An API server failure is an internal error, not -32000.
    let resp = response(
        &server,
        modern(
            json!(7),
            "resources/read",
            json!({"uri": "k8s://default/pods/broken"}),
        ),
    )
    .await;
    assert_eq!(resp["error"]["code"], -32603);
}

#[tokio::test]
async fn read_outside_the_namespace_allowlist_is_invalid_params() {
    let server = Server::from(cluster(vec!["team-a".to_string()]).await);
    let uri = "k8s://team-b/pods/web";
    let resp = response(
        &server,
        modern(json!(1), "resources/read", json!({"uri": uri})),
    )
    .await;
    assert_eq!(resp["error"]["code"], -32602);
    assert_eq!(resp["error"]["data"]["uri"], uri);
    assert!(resp["error"]["message"]
        .as_str()
        .unwrap()
        .contains("allowed"));
}

#[tokio::test]
async fn call_tool_and_get_prompt() {
    let server = server().await;
    let resp = response(
        &server,
        modern(
            json!("call-tool-example"),
            "tools/call",
            json!({"name": "list_namespaces", "arguments": {}}),
        ),
    )
    .await;
    let result = &resp["result"];
    assert_complete(result);
    assert!(result.get("ttlMs").is_none(), "tools/call isn't cacheable");
    assert!(result["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("default"));

    // examples/CallToolRequest names a tool this server doesn't have:
    // examples/InvalidParamsError/unknown-tool.json.
    let resp = response(
        &server,
        modern(
            json!("call-tool-example"),
            "tools/call",
            json!({"name": "get_weather", "arguments": {"location": "New York"}}),
        ),
    )
    .await;
    assert_eq!(
        resp["error"],
        json!({"code": -32602, "message": "Unknown tool: get_weather"})
    );

    let resp = response(
        &server,
        modern(json!("get-prompt-example"), "prompts/get",
               json!({"name": "diagnose-pod", "arguments": {"namespace": "default", "pod_name": "web"}})),
    )
    .await;
    assert_complete(&resp["result"]);
    assert!(resp["result"]["messages"].is_array());
    let resp = response(
        &server,
        modern(
            json!(3),
            "prompts/get",
            json!({"name": "code_review", "arguments": {}}),
        ),
    )
    .await;
    assert_eq!(resp["error"]["code"], -32602);
}

#[tokio::test]
async fn removed_and_unknown_methods_are_method_not_found() {
    let server = server().await;
    for method in [
        "initialize",
        "ping",
        "logging/setLevel",
        "resources/subscribe",
        "resources/unsubscribe",
        "subscriptions/listen",
        "notifications/initialized",
        "unknown/method",
    ] {
        let reply = call(&server, modern(json!(500), method, json!({}))).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{method}");
        let resp = serde_json::to_value(reply.response.unwrap()).unwrap();
        assert_eq!(resp["id"], 500, "{method}");
        assert_eq!(resp["error"]["code"], -32601, "{method}");
    }
}

#[tokio::test]
async fn version_and_meta_errors() {
    let server = server().await;
    // examples/UnsupportedProtocolVersionError/unsupported-version.json
    let mut body = modern(json!(1), "server/discover", json!({}));
    body["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"] = json!("1900-01-01");
    let reply = call(&server, body).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        serde_json::to_value(reply.response.unwrap()).unwrap(),
        json!({"jsonrpc": "2.0", "id": 1, "error": {
            "code": -32022,
            "message": "Unsupported protocol version",
            "data": {"supported": ["2026-07-28", "2025-11-25"], "requested": "1900-01-01"}
        }})
    );
    // A missing required _meta field is invalid params (400).
    let mut body = modern(json!(104), "server/discover", json!({}));
    body["params"]["_meta"]
        .as_object_mut()
        .unwrap()
        .remove("io.modelcontextprotocol/clientCapabilities");
    let reply = call(&server, body).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(reply.response.unwrap().error.unwrap().code, -32602);
    // clientInfo is optional.
    let mut body = modern(json!(105), "server/discover", json!({}));
    body["params"]["_meta"]
        .as_object_mut()
        .unwrap()
        .remove("io.modelcontextprotocol/clientInfo");
    let reply = call(&server, body).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert!(reply.response.unwrap().result.is_some());
    // server/discover without _meta.
    let reply = call(
        &server,
        json!({"jsonrpc": "2.0", "id": 101, "method": "server/discover", "params": {}}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(reply.response.unwrap().error.unwrap().code, -32602);
}

// --- 2025-11-25: unchanged ----------------------------------------------

#[tokio::test]
async fn initialize_example_gets_the_same_result_as_before() {
    // 2025-11-25 basic/lifecycle, "Initialization".
    let server = server().await;
    let resp = response(
        &server,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-11-25",
                "capabilities": {
                    "roots": {"listChanged": true},
                    "sampling": {},
                    "elicitation": {"form": {}, "url": {}}
                },
                "clientInfo": {
                    "name": "ExampleClient",
                    "title": "Example Client Display Name",
                    "version": "1.0.0"
                }
            }
        }),
    )
    .await;
    assert_eq!(
        resp,
        json!({"jsonrpc": "2.0", "id": 1, "result": {
            "protocolVersion": "2025-11-25",
            "capabilities": {"tools": {}, "resources": {}, "prompts": {}},
            "serverInfo": {"name": "mcp-k8s", "version": env!("CARGO_PKG_VERSION")},
            "instructions": mcp_k8s::mcp::SERVER_INSTRUCTIONS
        }})
    );
}

#[tokio::test]
async fn legacy_requests_are_served_as_before() {
    let server = server().await;
    // 2025-11-25 basic/utilities/ping.
    let resp = response(
        &server,
        json!({"jsonrpc": "2.0", "id": "123", "method": "ping"}),
    )
    .await;
    assert_eq!(resp, json!({"jsonrpc": "2.0", "id": "123", "result": {}}));
    // No 2026-07-28 fields.
    let resp = response(
        &server,
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
    )
    .await;
    for key in ["resultType", "ttlMs", "cacheScope", "_meta"] {
        assert!(resp["result"].get(key).is_none(), "{key}");
    }
    // resources/list lists the templates as it always has.
    let resp = response(
        &server,
        json!({"jsonrpc": "2.0", "id": 2, "method": "resources/list"}),
    )
    .await;
    let resources = resp["result"]["resources"].as_array().unwrap();
    assert_eq!(resources.len(), 12);
    assert_eq!(
        resources[11],
        json!({"uri": "k8s://cluster/namespaces/{name}", "name": "Kubernetes Namespace",
               "mimeType": "application/json"})
    );
    // Read errors keep -32000; unknown methods are 200 with -32601.
    let resp = response(
        &server,
        json!({"jsonrpc": "2.0", "id": 3, "method": "resources/read",
               "params": {"uri": "k8s://default/pods/missing"}}),
    )
    .await;
    assert_eq!(resp["error"]["code"], -32000);
    let reply = call(
        &server,
        json!({"jsonrpc": "2.0", "id": 4, "method": "resources/templates/list"}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.response.unwrap().error.unwrap().code, -32601);
    // notifications/initialized is still answered.
    let reply = call(
        &server,
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK);
    assert!(reply.response.unwrap().result.is_some());
}

#[tokio::test]
async fn notifications_to_drop() {
    let server = server().await;
    // 2026-07-28 basic/patterns/cancellation (no _meta), on either revision.
    let reply = call(
        &server,
        json!({"jsonrpc": "2.0", "method": "notifications/cancelled",
               "params": {"requestId": "123", "reason": "User requested cancellation"}}),
    )
    .await;
    assert!(reply.response.is_none());
    assert_eq!(reply.status, StatusCode::ACCEPTED);
    // Any notification carrying a 2026-07-28 claim.
    let reply = call(
        &server,
        json!({"jsonrpc": "2.0", "method": "notifications/progress",
               "params": {"progressToken": 1, "progress": 1, "_meta": example_meta()}}),
    )
    .await;
    assert!(reply.response.is_none());
}

// --- Streamable HTTP ------------------------------------------------------

async fn router(server: Server) -> axum::Router {
    let handle = metrics_exporter_prometheus::PrometheusBuilder::new()
        .build_recorder()
        .handle();
    build_router(
        server,
        HttpOptions {
            auth_token: None,
            origin_policy: http_security::OriginPolicy::new(&[], &[], false),
            max_request_bytes: 64 * 1024,
            request_timeout: Duration::from_secs(30),
        },
        handle,
        ResponseCache::disabled(),
    )
}

/// The headers a conforming 2026-07-28 client sends with `body`.
fn standard_headers(body: &Value) -> Vec<(String, String)> {
    let method = body["method"].as_str().unwrap().to_string();
    let mut headers = vec![
        ("MCP-Protocol-Version".to_string(), LATEST.to_string()),
        ("Mcp-Method".to_string(), method.clone()),
    ];
    if let Some(field) = streamable_http::mcp_name_field(&method) {
        if let Some(value) = body["params"][field].as_str() {
            headers.push(("Mcp-Name".to_string(), value.to_string()));
        }
    }
    headers
}

async fn send(
    router: &axum::Router,
    path: &str,
    body: &Value,
    headers: &[(String, String)],
) -> (StatusCode, HeaderMap, Option<Value>) {
    let mut req = axum::http::Request::post(path)
        .header(header::HOST, "mcp.internal:8080")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json, text/event-stream");
    for (name, value) in headers {
        req = req.header(name.as_str(), value.as_str());
    }
    let resp = router
        .clone()
        .oneshot(req.body(axum::body::Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let json = serde_json::from_slice(&bytes).ok();
    (status, headers, json)
}

#[tokio::test]
async fn http_serves_both_revisions_on_one_endpoint() {
    let router = router(server().await).await;
    let body = modern(json!(1), "tools/list", json!({}));
    let (status, headers, resp) = send(&router, "/mcp", &body, &standard_headers(&body)).await;
    assert_eq!(status, StatusCode::OK);
    assert_complete(&resp.unwrap()["result"]);
    assert!(!headers.contains_key("mcp-session-id"));

    let body = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"});
    let legacy = [("MCP-Protocol-Version".to_string(), "2025-11-25".to_string())];
    let (status, _, resp) = send(&router, "/mcp", &body, &legacy).await;
    assert_eq!(status, StatusCode::OK);
    assert!(resp.unwrap()["result"].get("resultType").is_none());

    // 2025-11-25 errors keep HTTP 200.
    let body = json!({"jsonrpc": "2.0", "id": 3, "method": "bogus/method"});
    let (status, _, resp) = send(&router, "/mcp", &body, &legacy).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(resp.unwrap()["error"]["code"], -32601);
}

#[tokio::test]
async fn http_status_codes() {
    let router = router(server().await).await;
    // Unknown and removed methods: 404 with -32601.
    for method in ["unknown/method", "ping", "initialize"] {
        let body = modern(json!(601), method, json!({}));
        let (status, _, resp) = send(&router, "/mcp", &body, &standard_headers(&body)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method}");
        assert_eq!(resp.unwrap()["error"]["code"], -32601, "{method}");
    }
    // Unsupported version, header and body agreeing: 400 with -32022.
    let mut body = modern(json!(301), "server/discover", json!({}));
    body["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"] = json!("v999.0.0");
    let headers = [
        ("MCP-Protocol-Version".to_string(), "v999.0.0".to_string()),
        ("Mcp-Method".to_string(), "server/discover".to_string()),
    ];
    let (status, _, resp) = send(&router, "/mcp", &body, &headers).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let resp = resp.unwrap();
    assert_eq!(
        (resp["id"].clone(), resp["error"]["code"].clone()),
        (json!(301), json!(-32022))
    );
    // A modern header without _meta: 400 with -32602.
    let body = json!({"jsonrpc": "2.0", "id": 101, "method": "server/discover", "params": {}});
    let (status, _, resp) = send(&router, "/mcp", &body, &standard_headers(&body)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(resp.unwrap()["error"]["code"], -32602);
    // Handler errors stay in the body with 200.
    let body = modern(
        json!(5),
        "resources/read",
        json!({"uri": "k8s://default/pods/missing"}),
    );
    let (status, _, resp) = send(&router, "/mcp", &body, &standard_headers(&body)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(resp.unwrap()["error"]["code"], -32602);
}

#[tokio::test]
async fn http_header_validation() {
    let router = router(server().await).await;
    let call_body = modern(
        json!(1),
        "tools/call",
        json!({"name": "list_namespaces", "arguments": {}}),
    );
    let with = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    };
    let reject = [
        (
            "version mismatch",
            with(&[
                ("MCP-Protocol-Version", "2025-11-25"),
                ("Mcp-Method", "tools/call"),
                ("Mcp-Name", "list_namespaces"),
            ]),
        ),
        (
            "version missing",
            with(&[
                ("Mcp-Method", "tools/call"),
                ("Mcp-Name", "list_namespaces"),
            ]),
        ),
        (
            "method missing",
            with(&[
                ("MCP-Protocol-Version", LATEST),
                ("Mcp-Name", "list_namespaces"),
            ]),
        ),
        (
            "method mismatch",
            with(&[
                ("MCP-Protocol-Version", LATEST),
                ("Mcp-Method", "tools/list"),
                ("Mcp-Name", "list_namespaces"),
            ]),
        ),
        (
            "method case",
            with(&[
                ("MCP-Protocol-Version", LATEST),
                ("Mcp-Method", "TOOLS/CALL"),
                ("Mcp-Name", "list_namespaces"),
            ]),
        ),
        (
            "name missing",
            with(&[
                ("MCP-Protocol-Version", LATEST),
                ("Mcp-Method", "tools/call"),
            ]),
        ),
        (
            "name mismatch",
            with(&[
                ("MCP-Protocol-Version", LATEST),
                ("Mcp-Method", "tools/call"),
                ("Mcp-Name", "wrong_tool_name"),
            ]),
        ),
        (
            "bad base64",
            with(&[
                ("MCP-Protocol-Version", LATEST),
                ("Mcp-Method", "tools/call"),
                ("Mcp-Name", "=?base64?SGVs!!!bG8=?="),
            ]),
        ),
    ];
    for (case, headers) in reject {
        let (status, _, resp) = send(&router, "/mcp", &call_body, &headers).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{case}");
        let resp = resp.unwrap();
        assert_eq!(resp["error"]["code"], -32020, "{case}: {resp}");
        assert_eq!(resp["id"], 1, "{case}");
    }
    let accept = [
        (
            "lowercase names",
            with(&[
                ("mcp-protocol-version", LATEST),
                ("mcp-method", "tools/call"),
                ("mcp-name", "list_namespaces"),
            ]),
        ),
        (
            "uppercase names",
            with(&[
                ("MCP-PROTOCOL-VERSION", LATEST),
                ("MCP-METHOD", "tools/call"),
                ("MCP-NAME", "list_namespaces"),
            ]),
        ),
        (
            "whitespace",
            with(&[
                ("MCP-Protocol-Version", LATEST),
                ("Mcp-Method", "tools/call"),
                ("Mcp-Name", "  list_namespaces  "),
            ]),
        ),
        // base64("list_namespaces")
        (
            "base64",
            with(&[
                ("MCP-Protocol-Version", LATEST),
                ("Mcp-Method", "tools/call"),
                ("Mcp-Name", "=?base64?bGlzdF9uYW1lc3BhY2Vz?="),
            ]),
        ),
    ];
    for (case, headers) in accept {
        let (status, _, resp) = send(&router, "/mcp", &call_body, &headers).await;
        assert_eq!(status, StatusCode::OK, "{case}: {resp:?}");
        assert!(resp.unwrap()["result"]["content"].is_array(), "{case}");
    }
}

#[tokio::test]
async fn http_sessions_and_get_stream_are_gone() {
    let router = router(server().await).await;
    // A session id from an older client is ignored, and none is minted.
    let body = modern(json!(1), "server/discover", json!({}));
    let mut headers = standard_headers(&body);
    headers.push(("Mcp-Session-Id".to_string(), "stale-session".to_string()));
    let (status, resp_headers, _) = send(&router, "/mcp", &body, &headers).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!resp_headers.contains_key("mcp-session-id"));
    // No GET stream and no session DELETE.
    for method in [http::Method::GET, http::Method::DELETE] {
        let req = axum::http::Request::builder()
            .method(method.clone())
            .uri("/mcp")
            .header(header::HOST, "mcp.internal:8080")
            .body(axum::body::Body::empty())
            .unwrap();
        let resp = router.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::METHOD_NOT_ALLOWED, "{method}");
    }
}

#[tokio::test]
async fn http_notifications_get_202() {
    let router = router(server().await).await;
    let body =
        json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 7}});
    let headers = [
        ("MCP-Protocol-Version".to_string(), LATEST.to_string()),
        (
            "Mcp-Method".to_string(),
            "notifications/cancelled".to_string(),
        ),
    ];
    let (status, _, resp) = send(&router, "/mcp", &body, &headers).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert!(resp.is_none());
}

#[tokio::test]
async fn sse_endpoint_follows_the_same_rules() {
    let router = router(server().await).await;
    let body = modern(json!(1), "tools/list", json!({}));
    let (status, headers, _) = send(&router, "/mcp/sse", &body, &standard_headers(&body)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers[header::CONTENT_TYPE]
        .to_str()
        .unwrap()
        .starts_with("text/event-stream"));
    let (status, _, resp) = send(&router, "/mcp/sse", &body, &[]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(resp.unwrap()["error"]["code"], -32020);
}

// --- stdio ----------------------------------------------------------------

async fn line(server: &Server, session: &mut RequestContext, message: Value) -> Option<Value> {
    stdio_message(server, session, &message.to_string())
        .await
        .map(|out| serde_json::from_str(&out).unwrap())
}

#[tokio::test]
async fn stdio_probe_and_fallback() {
    let server = server().await;
    let mut session = RequestContext::default();
    // A dual-era client probes with server/discover first: a modern server.
    let out = line(
        &server,
        &mut session,
        modern(json!("probe"), "server/discover", json!({})),
    )
    .await
    .unwrap();
    assert_eq!(out["result"]["supportedVersions"][0], LATEST);
    // A probe with a version this server doesn't speak gets the recognized
    // modern error listing what it does, so the client retries instead of
    // falling back.
    let mut probe = modern(json!("probe-2"), "server/discover", json!({}));
    probe["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"] = json!("2027-01-01");
    let out = line(&server, &mut session, probe).await.unwrap();
    assert_eq!(out["error"]["code"], -32022);
    assert_eq!(
        out["error"]["data"]["supported"],
        json!(["2026-07-28", "2025-11-25"])
    );
    assert!(
        session.session_client.is_none(),
        "2026-07-28 requests keep no state"
    );

    // A 2025-11-25 client opens with initialize, and gets a session.
    let out = line(
        &server,
        &mut session,
        json!({"jsonrpc": "2.0", "id": 0, "method": "initialize",
               "params": {"protocolVersion": "2025-11-25", "capabilities": {},
                          "clientInfo": {"name": "legacy-client", "version": "1.0"}}}),
    )
    .await
    .unwrap();
    assert_eq!(out["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(
        session
            .session_client
            .as_ref()
            .and_then(|c| c.name.as_deref()),
        Some("legacy-client")
    );
    // Both revisions are served on the same process.
    let out = line(
        &server,
        &mut session,
        modern(json!(9), "tools/list", json!({})),
    )
    .await
    .unwrap();
    assert_eq!(out["result"]["resultType"], "complete");
    let out = line(
        &server,
        &mut session,
        json!({"jsonrpc": "2.0", "id": 10, "method": "tools/list"}),
    )
    .await
    .unwrap();
    assert!(out["result"].get("resultType").is_none());
    // An initialize carrying 2026-07-28 _meta is method not found and
    // doesn't replace the session.
    let mut init = modern(
        json!(11),
        "initialize",
        json!({"protocolVersion": "2025-11-25"}),
    );
    init["params"]["clientInfo"] = json!({"name": "other", "version": "2"});
    let out = line(&server, &mut session, init).await.unwrap();
    assert_eq!(out["error"]["code"], -32601);
    assert_eq!(
        session
            .session_client
            .as_ref()
            .and_then(|c| c.name.as_deref()),
        Some("legacy-client")
    );
}

#[tokio::test]
async fn stdio_writes_nothing_for_dropped_notifications() {
    let server = server().await;
    let mut session = RequestContext::default();
    let cancelled = json!({"jsonrpc": "2.0", "method": "notifications/cancelled",
                           "params": {"requestId": "123"}});
    assert!(line(&server, &mut session, cancelled).await.is_none());
    assert!(stdio_message(&server, &mut session, "   ").await.is_none());
    let out = stdio_message(&server, &mut session, "{not json")
        .await
        .unwrap();
    assert!(out.contains("-32700"), "{out}");
}

// --- Extensions -------------------------------------------------------------

/// An extension with one method and its own `echo://` resources.
struct Echo;

impl Extension for Echo {
    fn id(&self) -> &str {
        "com.example/echo"
    }

    fn settings(&self) -> Value {
        json!({"loud": true})
    }

    fn resources(&self) -> Vec<Value> {
        vec![json!({"uri": "echo://a", "name": "a"})]
    }

    fn handle<'a>(
        &'a self,
        request: ExtensionRequest<'a>,
    ) -> BoxFuture<'a, Option<Result<MethodResult, JsonRpcError>>> {
        Box::pin(async move {
            match (request.method, request.uri()) {
                ("echo/list", _) => Some(Ok(MethodResult::cacheable(
                    json!({"echoes": [], "modern": request.meta.is_some()}),
                    CacheHint::public(60_000),
                ))),
                ("resources/read", Some(uri)) if uri.starts_with("echo://") => {
                    Some(if uri == "echo://missing" {
                        Err(JsonRpcError::resource_not_found(uri))
                    } else {
                        // No hint: the dispatcher adds the default.
                        Ok(MethodResult::new(
                            json!({"contents": [{"uri": uri, "text": "hi"}]}),
                        ))
                    })
                }
                _ => None,
            }
        })
    }
}

#[tokio::test]
async fn extensions_plug_into_dispatch_and_capabilities() {
    let server = Server::new(cluster(vec![]).await, Extensions::new().with(Echo));
    let resp = response(&server, modern(json!(1), "server/discover", json!({}))).await;
    assert_eq!(
        resp["result"]["capabilities"]["extensions"],
        json!({"com.example/echo": {"loud": true}})
    );
    // Extensions are 2026-07-28 only: initialize declares none.
    let resp = response(
        &server,
        json!({"jsonrpc": "2.0", "id": 2, "method": "initialize",
               "params": {"protocolVersion": "2025-11-25", "capabilities": {}}}),
    )
    .await;
    assert!(resp["result"]["capabilities"].get("extensions").is_none());

    // Extension methods get the 2026-07-28 envelope, and 2025-11-25 doesn't
    // see them.
    let resp = response(&server, modern(json!(3), "echo/list", json!({}))).await;
    assert_complete(&resp["result"]);
    assert_cache(&resp["result"], 60_000, "public");
    assert_eq!(resp["result"]["modern"], true);
    let resp = response(
        &server,
        json!({"jsonrpc": "2.0", "id": 4, "method": "echo/list"}),
    )
    .await;
    assert_eq!(resp["error"]["code"], -32601);
    let resp = response(
        &server,
        json!({"jsonrpc": "2.0", "id": 4, "method": "resources/read", "params": {"uri": "echo://a"}}),
    )
    .await;
    assert_eq!(resp["error"]["code"], -32000);

    // Their resources are listed.
    let resp = response(&server, modern(json!(9), "resources/list", json!({}))).await;
    assert_eq!(
        resp["result"]["resources"],
        json!([{"uri": "echo://a", "name": "a"}])
    );

    // resources/read of the extension's URIs.
    let resp = response(
        &server,
        modern(json!(5), "resources/read", json!({"uri": "echo://a"})),
    )
    .await;
    assert_eq!(resp["result"]["contents"][0]["text"], "hi");
    assert_cache(&resp["result"], 0, "private");
    let resp = response(
        &server,
        modern(json!(6), "resources/read", json!({"uri": "echo://missing"})),
    )
    .await;
    assert_eq!(resp["error"]["data"]["uri"], "echo://missing");
    // Still nobody's URI: not found.
    let resp = response(
        &server,
        modern(json!(7), "resources/read", json!({"uri": "other://x"})),
    )
    .await;
    assert_eq!(resp["error"]["message"], "Resource not found");
    // Unknown methods still 404.
    let reply = call(&server, modern(json!(8), "echo/missing", json!({}))).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
}

// --- Skills (the bundled skills, served as an extension) ------------------

fn sha256(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let hex: String = Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("sha256:{hex}")
}

/// The Skills extension's example flow over the server's 2026-07-28 path:
/// discover the extension, list the skills, load and verify a `SKILL.md`,
/// browse a directory, read a supporting file, refresh with `skills/get`.
#[tokio::test]
async fn skills_over_2026_07_28_end_to_end() {
    let server = server().await;
    let ok = |resp: Value, id: u64| -> Value {
        assert_eq!(resp["id"], id, "{resp}");
        assert!(resp.get("error").is_none(), "{resp}");
        let result = resp["result"].clone();
        assert_complete(&result);
        assert_cache(&result, 300_000, "public");
        result
    };

    // server/discover declares the extension and the resources capability.
    let discover = ok(
        response(&server, modern(json!(1), "server/discover", json!({}))).await,
        1,
    );
    assert_eq!(
        discover["capabilities"]["extensions"]["io.modelcontextprotocol/skills"],
        json!({"directoryRead": true})
    );
    assert!(discover["capabilities"]["resources"].is_object());

    // skills/list: complete entries with manifests.
    let list = ok(
        response(&server, modern(json!(2), "skills/list", json!({}))).await,
        2,
    );
    let entries = list["skills"].as_array().unwrap();
    assert_eq!(entries.len(), mcp_k8s::skills::bundled_names().len());
    let entry = entries
        .iter()
        .find(|e| e["frontmatter"]["name"] == "troubleshoot-workload")
        .unwrap()
        .clone();
    assert_eq!(entry["uri"], "skill://troubleshoot-workload/SKILL.md");
    let manifest: std::collections::BTreeMap<String, (String, u64)> = entry["resources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["uri"].as_str().unwrap().to_string(),
                (
                    r["digest"].as_str().unwrap().to_string(),
                    r["size"].as_u64().unwrap(),
                ),
            )
        })
        .collect();
    let verify = |uri: &str, text: &str| {
        let (digest, size) = &manifest[uri];
        assert_eq!(text.len() as u64, *size, "{uri}");
        assert_eq!(&sha256(text.as_bytes()), digest, "{uri}");
    };

    // Load: resources/read of SKILL.md, verified against the manifest.
    let read = ok(
        response(
            &server,
            modern(json!(3), "resources/read", json!({"uri": entry["uri"]})),
        )
        .await,
        3,
    );
    assert_eq!(read["contents"][0]["mimeType"], "text/markdown");
    verify(
        entry["uri"].as_str().unwrap(),
        read["contents"][0]["text"].as_str().unwrap(),
    );

    // Browse references/, and read and verify each supporting file.
    let references = ok(
        response(
            &server,
            modern(
                json!(4),
                "resources/directory/read",
                json!({"uri": "skill://troubleshoot-workload/references"}),
            ),
        )
        .await,
        4,
    );
    let children = references["resources"].as_array().unwrap();
    assert!(!children.is_empty());
    for child in children {
        let uri = child["uri"].as_str().unwrap();
        let read = ok(
            response(
                &server,
                modern(json!(5), "resources/read", json!({"uri": uri})),
            )
            .await,
            5,
        );
        verify(uri, read["contents"][0]["text"].as_str().unwrap());
    }

    // Refresh: skills/get returns the same entry.
    let got = ok(
        response(
            &server,
            modern(json!(6), "skills/get", json!({"uri": entry["uri"]})),
        )
        .await,
        6,
    );
    assert_eq!(got["skill"], entry);

    // Errors are invalid params, with the URI, in the body (HTTP 200).
    for (method, uri) in [
        ("skills/get", "skill://no-such-skill/SKILL.md"),
        ("resources/read", "skill://safe-rollout/missing.md"),
    ] {
        let reply = call(&server, modern(json!(7), method, json!({"uri": uri}))).await;
        assert_eq!(reply.status, StatusCode::OK, "{method}");
        let error = reply.response.unwrap().error.unwrap();
        assert_eq!(error.code, -32602, "{method}");
        assert_eq!(error.data, Some(json!({"uri": uri})), "{method}");
    }

    // 2025-11-25 clients don't get the extension.
    let resp = response(
        &server,
        json!({"jsonrpc": "2.0", "id": 8, "method": "skills/list"}),
    )
    .await;
    assert_eq!(resp["error"]["code"], -32601);
}

#[tokio::test]
async fn skills_over_streamable_http() {
    let router = router(server().await).await;
    // resources/read of a skill file carries Mcp-Name like any other read.
    let body = modern(
        json!(1),
        "resources/read",
        json!({"uri": "skill://safe-rollout/SKILL.md"}),
    );
    let (status, _, resp) = send(&router, "/mcp", &body, &standard_headers(&body)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(resp.unwrap()["result"]["contents"][0]["text"]
        .as_str()
        .unwrap()
        .starts_with("---\nname: safe-rollout"));
    let mut headers = standard_headers(&body);
    headers.retain(|(name, _)| name != "Mcp-Name");
    let (status, _, resp) = send(&router, "/mcp", &body, &headers).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(resp.unwrap()["error"]["code"], -32020);
    // skills/list needs no Mcp-Name.
    let body = modern(json!(2), "skills/list", json!({}));
    let (status, _, resp) = send(&router, "/mcp", &body, &standard_headers(&body)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(resp.unwrap()["result"]["skills"].is_array());
}
