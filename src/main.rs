mod http_security;

use std::io::BufRead;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{ConnectInfo, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use clap::Parser;
use futures::stream;
use subtle::ConstantTimeEq;
use tracing::{Instrument, Span};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::Layer;
use utoipa::OpenApi;
use utoipa_swagger_ui::SwaggerUi;
use uuid::Uuid;

use mcp_k8s::mcp::revision::{
    self, CacheHint, DiscoverResult, Era, Implementation, MethodResult, Rejection, RequestMeta,
    ServerCapabilities,
};
use mcp_k8s::mcp::{
    error_response_with, method_not_found, streamable_http, success_response, ExtensionRequest,
    Extensions, JsonRpcError, JsonRpcRequest, JsonRpcResponse,
};
use mcp_k8s::permissions::ActionPermissions;
use mcp_k8s::policy::WorkloadPolicy;
use mcp_k8s::resources::generic::GetObjectError;
use mcp_k8s::skills::SkillRegistry;
use mcp_k8s::telemetry::{self, semconv, ClientInfo, ToolCall, W3cTraceContext};
use mcp_k8s::{ClusterManager, K8sClient, ResponseCache};

mod otel;

/// The protocol version `initialize` answers with (2025-11-25 clients).
/// 2026-07-28 requests carry their version in `_meta` instead.
const PROTOCOL_VERSION: &str = revision::LEGACY_PROTOCOL_VERSION;
/// Caching hints for results that change only when the server restarts with
/// other settings (`server/discover` and the lists). They're the same for
/// every caller of this server.
const STATIC_CACHE: CacheHint = CacheHint::public(300_000);
/// Caching hints for `resources/read`: live objects, stale at once, and never
/// shared (they may hold Secret data).
const LIVE_CACHE: CacheHint = CacheHint::private(0);
/// The prompts `prompts/get` serves (span names use only these).
const PROMPTS: &[&str] = &[
    "diagnose-pod",
    "review-namespace-rbac",
    "cluster-health-check",
    "resource-usage-report",
];

#[derive(OpenApi)]
#[openapi(
    info(
        title = "mcp-k8s",
        version = env!("CARGO_PKG_VERSION"),
        description = "Kubernetes MCP (Model Context Protocol) server. Exposes Kubernetes \
                       cluster operations as MCP tools over JSON-RPC 2.0.",
        license(name = "MIT"),
    ),
    paths(handle_mcp_http, healthz),
    components(schemas(JsonRpcRequest, JsonRpcResponse, JsonRpcError)),
    tags(
        (name = "mcp", description = "MCP JSON-RPC endpoint"),
        (name = "health", description = "Health check"),
    )
)]
struct ApiDoc;

#[derive(Parser)]
#[command(name = "mcp-k8s", about = "Kubernetes MCP server")]
struct Cli {
    /// Run in HTTP server mode (for in-cluster deployment).
    /// Without this flag, the server runs in stdio mode.
    #[arg(long)]
    http: bool,

    /// HTTP listen address (only used with --http).
    #[arg(long, default_value = "0.0.0.0:8080", env = "MCP_K8S_LISTEN")]
    listen: String,

    /// Comma-separated list of allowed namespaces.
    /// Empty means all namespaces are allowed.
    #[arg(long, env = "MCP_K8S_NAMESPACES", value_delimiter = ',')]
    namespaces: Vec<String>,

    /// Globally disable create actions.
    #[arg(long, env = "DISABLE_CREATE")]
    disable_create: bool,

    /// Globally disable update actions.
    #[arg(long, env = "DISABLE_UPDATE")]
    disable_update: bool,

    /// Globally disable delete actions.
    #[arg(long, env = "DISABLE_DELETE")]
    disable_delete: bool,

    /// Comma-separated list of per-resource action overrides to disable
    /// (e.g. "deployment-delete,pod-create").
    #[arg(long = "disable", env = "MCP_K8S_DISABLE", value_delimiter = ',')]
    disable_actions: Vec<String>,

    /// Bearer token for HTTP endpoint authentication.
    /// When set, all requests (except /healthz and the API docs)
    /// must include an `Authorization: Bearer <token>` header. Prefer
    /// --auth-token-file or the AUTH_TOKEN variable: command-line arguments
    /// are visible to other users through `ps`.
    #[arg(long, env = "AUTH_TOKEN", conflicts_with = "auth_token_file")]
    auth_token: Option<String>,

    /// Read the bearer token from this file (trailing newline stripped), e.g. a
    /// mounted Kubernetes Secret.
    #[arg(long, env = "AUTH_TOKEN_FILE")]
    auth_token_file: Option<String>,

    /// Comma-separated host names the HTTP server answers to (DNS-rebinding
    /// protection), e.g. "mcp-k8s.mcp.svc,mcp.example.com". Requests with any
    /// other Host get 403 (/healthz is exempt). Default: localhost, 127.0.0.1
    /// and [::1] when --listen is a loopback address, otherwise any host.
    #[arg(long, env = "MCP_K8S_ALLOWED_HOSTS", value_delimiter = ',')]
    allowed_hosts: Vec<String>,

    /// Comma-separated origins (scheme://host[:port]) that browser-based MCP
    /// clients may call from: they get CORS headers and pass the cross-site
    /// check. Default: none (no CORS; cross-site browser requests get 403).
    #[arg(long, env = "MCP_K8S_CORS_ALLOWED_ORIGINS", value_delimiter = ',')]
    cors_allowed_origins: Vec<String>,

    /// Maximum HTTP request body size in bytes.
    #[arg(long, env = "MCP_K8S_MAX_REQUEST_BYTES", default_value = "4194304")]
    max_request_bytes: usize,

    /// HTTP request timeout in seconds (408 after that). Must exceed the
    /// longest tool call: watch_resource caps at 30 s, exec_pod at 300 s.
    #[arg(long, env = "MCP_K8S_REQUEST_TIMEOUT_SECS", default_value = "360")]
    request_timeout_secs: u64,

    /// Path to TLS certificate PEM file (enables HTTPS when paired with --tls-key).
    #[arg(long, env = "TLS_CERT")]
    tls_cert: Option<String>,

    /// Path to TLS private key PEM file (enables HTTPS when paired with --tls-cert).
    #[arg(long, env = "TLS_KEY")]
    tls_key: Option<String>,

    /// Let tools return Secret values (off by default): get_secret with
    /// decode=true, and Secret data in get_resource_json / resources/read.
    /// Without it, values are redacted everywhere and only keys are shown.
    #[arg(long, env = "ENABLE_SECRET_DECODE")]
    enable_secret_decode: bool,

    /// Keep secret decoding disabled even if --enable-secret-decode is set.
    /// It's off by default since v0.7.0; this flag still works so existing
    /// deployments that pass it keep starting.
    #[arg(long, env = "DISABLE_SECRET_DECODE", hide = true)]
    disable_secret_decode: bool,

    /// Enable the apply_manifest tool (off by default). It's a raw server-side
    /// apply that skips the workload guardrails below (the namespace allowlist
    /// and the --disable switches still apply), for users who know exactly
    /// what they're applying. MCP clients are told it's destructive.
    #[arg(long, env = "ENABLE_APPLY_MANIFEST")]
    enable_apply_manifest: bool,

    /// Keep apply_manifest disabled even if --enable-apply-manifest is set.
    /// It's off by default since v0.6.0; this flag still works so existing
    /// deployments that pass it keep starting.
    #[arg(long, env = "DISABLE_APPLY_MANIFEST", hide = true)]
    disable_apply_manifest: bool,

    /// Log output format: "text" (default) or "json" for structured JSON logging.
    #[arg(long, default_value = "text", env = "LOG_FORMAT")]
    log_format: String,

    /// Response cache TTL in seconds for list operations.
    /// Set to 0 (default) to disable caching.
    #[arg(long, env = "CACHE_TTL", default_value = "0")]
    cache_ttl: u64,

    // --- Workload guardrails (see docs/src/permissions.md). The typed tools and
    // the custom resource tools enforce them (apply_manifest, when enabled,
    // doesn't); each flag relaxes one rule.
    /// Allow privileged containers (and Windows hostProcess, and namespaces
    /// labelled pod-security.kubernetes.io/*=privileged).
    #[arg(long, env = "MCP_K8S_ALLOW_PRIVILEGED")]
    allow_privileged: bool,

    /// Allow allowPrivilegeEscalation: true.
    #[arg(long, env = "MCP_K8S_ALLOW_PRIVILEGE_ESCALATION")]
    allow_privilege_escalation: bool,

    /// Allow hostNetwork, hostPID and hostIPC.
    #[arg(long, env = "MCP_K8S_ALLOW_HOST_NAMESPACES")]
    allow_host_namespaces: bool,

    /// Allow hostPath volumes.
    #[arg(long, env = "MCP_K8S_ALLOW_HOST_PATH")]
    allow_host_path: bool,

    /// Allow hostPort on container ports.
    #[arg(long, env = "MCP_K8S_ALLOW_HOST_PORTS")]
    allow_host_ports: bool,

    /// Allow unconfined seccomp/AppArmor profiles, custom SELinux options,
    /// procMount Unmasked, unsafe sysctls, and probe/hook hosts other than
    /// localhost.
    #[arg(long, env = "MCP_K8S_ALLOW_UNCONFINED")]
    allow_unconfined: bool,

    /// Comma-separated capabilities containers may add beyond the runtime's
    /// default set (e.g. "NET_ADMIN,SYS_TIME"; "ALL" allows any).
    #[arg(long, env = "MCP_K8S_ALLOW_CAPABILITIES", value_delimiter = ',')]
    allow_capabilities: Vec<String>,

    /// Comma-separated volume types allowed beyond configMap, secret,
    /// emptyDir, persistentVolumeClaim, projected, downwardAPI and ephemeral
    /// (e.g. "nfs,csi"; "*" allows any except hostPath).
    #[arg(long, env = "MCP_K8S_ALLOW_VOLUME_TYPES", value_delimiter = ',')]
    allow_volume_types: Vec<String>,

    /// Comma-separated image registry allowlist (e.g.
    /// "ghcr.io/myorg,docker.io/library"). Empty allows any registry.
    #[arg(long, env = "MCP_K8S_ALLOWED_REGISTRIES", value_delimiter = ',')]
    allowed_registries: Vec<String>,

    /// Allow NodePort Services.
    #[arg(long, env = "MCP_K8S_ALLOW_NODEPORT")]
    allow_nodeport: bool,

    /// Allow LoadBalancer Services, loadBalancer* fields and cloud
    /// load-balancer annotations.
    #[arg(long, env = "MCP_K8S_ALLOW_LOADBALANCER")]
    allow_loadbalancer: bool,

    /// Allow ExternalName Services and spec.externalIPs.
    #[arg(long, env = "MCP_K8S_ALLOW_EXTERNAL_SERVICES")]
    allow_external_services: bool,

    /// Allow *-snippet ingress annotations and nginx configuration syntax in
    /// ingress-nginx annotation values.
    #[arg(long, env = "MCP_K8S_ALLOW_INGRESS_SNIPPETS")]
    allow_ingress_snippets: bool,

    /// Comma-separated Ingress annotation keys to accept (trailing * matches a
    /// prefix). When set, every other annotation is rejected.
    #[arg(
        long,
        env = "MCP_K8S_INGRESS_ANNOTATION_ALLOWLIST",
        value_delimiter = ','
    )]
    ingress_annotation_allowlist: Vec<String>,

    /// Comma-separated Ingress annotation keys to reject (trailing * matches a
    /// prefix).
    #[arg(
        long,
        env = "MCP_K8S_INGRESS_ANNOTATION_DENYLIST",
        value_delimiter = ','
    )]
    ingress_annotation_denylist: Vec<String>,

    /// Comma-separated kinds the custom resource tools may write although they
    /// are rejected by default (cluster-scoped kinds). "Kind" or "group/Kind";
    /// "*" allows all.
    #[arg(long, env = "MCP_K8S_ALLOW_MANIFEST_KINDS", value_delimiter = ',')]
    allow_manifest_kinds: Vec<String>,

    /// Comma-separated custom resource API groups that may be written
    /// (e.g. "cert-manager.io"; "*" allows any). Default: none.
    #[arg(
        long,
        env = "MCP_K8S_ALLOW_CUSTOM_RESOURCE_GROUPS",
        value_delimiter = ','
    )]
    allow_custom_resource_groups: Vec<String>,

    /// Allow RBAC escalation primitives (escalate/bind/impersonate verbs,
    /// wildcards, aggregation, binding cluster-admin or anonymous subjects,
    /// service-account token Secrets).
    #[arg(long, env = "MCP_K8S_ALLOW_RBAC_ESCALATION")]
    allow_rbac_escalation: bool,

    /// Let approve_csr approve CertificateSigningRequests for privileged
    /// identities (system:masters, other system: users and groups) and
    /// requests whose subject can't be parsed.
    #[arg(long, env = "MCP_K8S_ALLOW_PRIVILEGED_CSR")]
    allow_privileged_csr: bool,

    /// Don't fill in the restricted securityContext and
    /// automountServiceAccountToken: false defaults in the typed create tools.
    #[arg(long, env = "MCP_K8S_NO_SECURE_DEFAULTS")]
    no_secure_defaults: bool,

    /// Comma-separated list of kubeconfig context names to load.
    /// Each context becomes a named cluster that can be switched via MCP tools.
    /// The first context (or the default if none specified) becomes the active cluster.
    #[arg(long, env = "MCP_K8S_CONTEXTS", value_delimiter = ',')]
    contexts: Vec<String>,
}

#[tokio::main]
async fn main() {
    rustls::crypto::ring::default_provider()
        .install_default()
        .expect("Failed to install rustls crypto provider");

    let cli = Cli::parse();

    // The OTLP pipeline feeds the subscriber, so build it first and report
    // on it once logging is up. It stays empty unless an endpoint is set.
    let (pipeline, otel_warnings) = otel::Pipeline::from_env();
    init_tracing(&cli.log_format, !cli.http, &pipeline);
    for warning in otel_warnings {
        tracing::warn!("{warning}");
    }
    let signals = pipeline.signals();
    if signals != otel::Signals::default() {
        tracing::info!(
            traces = signals.traces,
            metrics = signals.metrics,
            logs = signals.logs,
            "exporting OTLP over http/protobuf"
        );
    }

    let policy = workload_policy(&cli);
    let namespaces: Vec<String> = cli
        .namespaces
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect();

    let permissions = ActionPermissions::new(
        cli.disable_create,
        cli.disable_update,
        cli.disable_delete,
        cli.disable_actions,
        cli.enable_secret_decode && !cli.disable_secret_decode,
        cli.enable_apply_manifest && !cli.disable_apply_manifest,
    )
    .with_workload_policy(policy);

    let contexts: Vec<String> = cli.contexts.into_iter().filter(|s| !s.is_empty()).collect();

    let cluster_manager = if contexts.is_empty() {
        // No explicit contexts: use the default kubeconfig context
        let kube_client = kube::Client::try_default()
            .await
            .expect("Failed to create Kubernetes client");
        let client = K8sClient::new(kube_client, namespaces.clone(), permissions.clone());
        ClusterManager::new(client, "default".to_string()).await
    } else {
        // Load each named kubeconfig context as a separate cluster
        let first_name = contexts[0].clone();
        let mut manager: Option<ClusterManager> = None;

        for ctx_name in &contexts {
            let config = kube::Config::from_kubeconfig(&kube::config::KubeConfigOptions {
                context: Some(ctx_name.clone()),
                ..Default::default()
            })
            .await
            .unwrap_or_else(|e| {
                eprintln!("Failed to load kubeconfig context '{ctx_name}': {e}");
                std::process::exit(1);
            });

            let kube_client = kube::Client::try_from(config).unwrap_or_else(|e| {
                eprintln!("Failed to create client for context '{ctx_name}': {e}");
                std::process::exit(1);
            });

            let client = K8sClient::new(kube_client, namespaces.clone(), permissions.clone());

            match &manager {
                None => {
                    manager = Some(ClusterManager::new(client, ctx_name.clone()).await);
                }
                Some(m) => {
                    m.add_cluster(ctx_name.clone(), client).await;
                }
            }
        }

        let manager = manager.unwrap();
        // The first context is active by default (set during ClusterManager::new)
        tracing::info!(
            contexts = ?contexts,
            active = %first_name,
            "loaded {} cluster contexts",
            contexts.len()
        );
        manager
    };

    let cache = if cli.cache_ttl > 0 {
        tracing::info!(ttl = cli.cache_ttl, "response cache enabled");
        ResponseCache::new(cli.cache_ttl, true)
    } else {
        ResponseCache::disabled()
    };
    let server = Server::new(cluster_manager, default_extensions());

    if cli.http {
        let auth_token =
            match resolve_auth_token(cli.auth_token.as_deref(), cli.auth_token_file.as_deref()) {
                Ok(token) => token,
                Err(e) => {
                    eprintln!("Error: {e}");
                    std::process::exit(1);
                }
            };
        let loopback = http_security::is_loopback_listen(&cli.listen);
        if auth_token.is_none() && !loopback {
            tracing::warn!(
                listen = %cli.listen,
                "the HTTP API is unauthenticated on a non-loopback address: anyone who can reach it \
                 can use every enabled tool. Set --auth-token-file (or AUTH_TOKEN), or listen on \
                 127.0.0.1"
            );
        }
        let origin_policy = http_security::OriginPolicy::new(
            &cli.allowed_hosts,
            &cli.cors_allowed_origins,
            loopback,
        );
        if origin_policy.allowed_hosts.is_none() {
            tracing::warn!(
                "no --allowed-hosts: requests for any Host are accepted, so a DNS-rebinding \
                 page could reach the server from a browser that can. Set --allowed-hosts to the \
                 names clients use"
            );
        }
        let http_options = HttpOptions {
            auth_token,
            origin_policy,
            max_request_bytes: cli.max_request_bytes,
            request_timeout: Duration::from_secs(cli.request_timeout_secs),
        };
        // Both servers drain in-flight requests on SIGTERM/SIGINT and return.

        match (&cli.tls_cert, &cli.tls_key) {
            (Some(cert_path), Some(key_path)) => {
                run_https(
                    server,
                    &cli.listen,
                    cert_path,
                    key_path,
                    http_options,
                    cache,
                )
                .await;
            }
            (None, None) => {
                run_http(server, &cli.listen, http_options, cache).await;
            }
            _ => {
                eprintln!("Error: --tls-cert and --tls-key must both be provided for TLS");
                std::process::exit(1);
            }
        }
    } else {
        // Stdio reads stdin synchronously, so a signal can't interrupt it:
        // flush telemetry and exit from a task instead.
        let on_signal = pipeline.clone();
        tokio::spawn(async move {
            shutdown_signal().await;
            on_signal.shutdown();
            std::process::exit(0);
        });
        run_stdio(server).await;
    }

    pipeline.shutdown();
}

/// Console logs (`RUST_LOG`, `--log-format`; stderr in stdio mode) plus the
/// OTLP layers. Each layer has its own filter, so `RUST_LOG=warn` quiets the
/// console without starving the exporters.
fn init_tracing(log_format: &str, stdio: bool, pipeline: &otel::Pipeline) {
    let mut console_filter =
        tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    // Metric events carry no message and would print as noise, unless asked for.
    let asked = std::env::var("RUST_LOG").is_ok_and(|v| v.contains(semconv::METRICS_TARGET));
    if !asked {
        if let Ok(directive) = format!("{}=off", semconv::METRICS_TARGET).parse() {
            console_filter = console_filter.add_directive(directive);
        }
    }
    // In stdio mode stdout carries the JSON-RPC stream, so logs go to stderr.
    let writer = if stdio {
        tracing_subscriber::fmt::writer::BoxMakeWriter::new(std::io::stderr)
    } else {
        tracing_subscriber::fmt::writer::BoxMakeWriter::new(std::io::stdout)
    };
    let console: otel::BoxedLayer = if log_format == "json" {
        tracing_subscriber::fmt::layer()
            .json()
            .with_writer(writer)
            .with_filter(console_filter)
            .boxed()
    } else {
        tracing_subscriber::fmt::layer()
            .with_writer(writer)
            .with_filter(console_filter)
            .boxed()
    };
    let mut layers = vec![console];
    layers.extend(pipeline.layers());
    tracing_subscriber::registry().with(layers).init();
}

/// Resolves on SIGINT (Ctrl-C) or, on Unix, SIGTERM.
async fn shutdown_signal() {
    let ctrl_c = async {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
    tracing::info!("shutting down");
}

// ---------------------------------------------------------------------------
// Stdio mode
// ---------------------------------------------------------------------------

/// Build the workload guardrail policy from the CLI flags.
fn workload_policy(cli: &Cli) -> WorkloadPolicy {
    fn list(values: &[String]) -> Vec<String> {
        values
            .iter()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .collect()
    }
    let mut policy = WorkloadPolicy::default();
    policy.allow_privileged = cli.allow_privileged;
    policy.allow_privilege_escalation = cli.allow_privilege_escalation;
    policy.allow_host_namespaces = cli.allow_host_namespaces;
    policy.allow_host_path = cli.allow_host_path;
    policy.allow_host_ports = cli.allow_host_ports;
    policy.allow_unconfined = cli.allow_unconfined;
    policy.allowed_capabilities = list(&cli.allow_capabilities);
    policy.allowed_volume_types = list(&cli.allow_volume_types);
    policy.allowed_registries = list(&cli.allowed_registries);
    policy.allow_node_port = cli.allow_nodeport;
    policy.allow_load_balancer = cli.allow_loadbalancer;
    policy.allow_external_services = cli.allow_external_services;
    policy.allow_ingress_snippets = cli.allow_ingress_snippets;
    policy.ingress_annotation_allowlist = list(&cli.ingress_annotation_allowlist);
    policy.ingress_annotation_denylist = list(&cli.ingress_annotation_denylist);
    policy.allowed_manifest_kinds = list(&cli.allow_manifest_kinds);
    policy.allowed_custom_resource_groups = list(&cli.allow_custom_resource_groups);
    policy.allow_rbac_escalation = cli.allow_rbac_escalation;
    policy.allow_privileged_csr = cli.allow_privileged_csr;
    policy.secure_defaults = !cli.no_secure_defaults;
    policy
}

async fn run_stdio(server: Server) {
    let stdin = std::io::stdin();
    let reader = stdin.lock();
    // A 2025-11-25 client's `initialize` opens a session for the life of the
    // process: its client info is attached to its later requests. 2026-07-28
    // requests carry their own `_meta` and never touch it.
    let mut session = RequestContext::default();

    for line in reader.lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => break,
        };
        if let Some(output) = stdio_message(&server, &mut session, &line).await {
            println!("{output}");
        }
    }
}

/// Handle one line of the stdio transport. Returns the line to write back,
/// if any: notifications the server drops get none.
async fn stdio_message(
    server: &Server,
    session: &mut RequestContext,
    line: &str,
) -> Option<String> {
    if line.trim().is_empty() {
        return None;
    }

    let request: JsonRpcRequest = match serde_json::from_str(line) {
        Ok(r) => r,
        Err(e) => {
            let err = serde_json::json!({
                "jsonrpc": "2.0",
                "id": null,
                "error": { "code": -32700, "message": format!("Parse error: {e}") }
            });
            return Some(serde_json::to_string(&err).unwrap());
        }
    };

    let initialize =
        (request.method == "initialize").then(|| ClientInfo::from_initialize(&request.params));
    let response = dispatch(server, request, session).await.response?;
    // Only the 2025-11-25 handshake succeeds: an `initialize` carrying
    // 2026-07-28 `_meta` is method not found and leaves the session alone.
    if let (Some(client), Some(_)) = (initialize, &response.result) {
        session.session_client = Some(client);
        session.protocol_version = Some(PROTOCOL_VERSION.to_string());
    }
    Some(serde_json::to_string(&response).unwrap())
}

// ---------------------------------------------------------------------------
// Bearer token auth middleware
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct AuthState {
    token: Option<String>,
}

async fn auth_middleware(
    State(auth): State<AuthState>,
    request: Request,
    next: Next,
) -> impl IntoResponse {
    if let Some(ref expected) = auth.token {
        let path = request.uri().path();

        let skip = path == "/healthz" || path.starts_with("/swagger-ui") || path == "/openapi.json";

        if !skip {
            let authorized = request
                .headers()
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.strip_prefix("Bearer "))
                .map(|t| {
                    let expected_bytes = expected.as_bytes();
                    let provided_bytes = t.as_bytes();
                    // Length check leaks length info, but the token length is not
                    // secret and ct_eq requires equal-length slices.
                    expected_bytes.len() == provided_bytes.len()
                        && bool::from(expected_bytes.ct_eq(provided_bytes))
                })
                .unwrap_or(false);

            if !authorized {
                return StatusCode::UNAUTHORIZED.into_response();
            }
        }
    }

    next.run(request).await.into_response()
}

// ---------------------------------------------------------------------------
// HTTP mode
// ---------------------------------------------------------------------------

/// `/openapi.json` and the Swagger UI at `/swagger-ui`.
fn docs_router<S: Clone + Send + Sync + 'static>() -> axum::Router<S> {
    SwaggerUi::new("/swagger-ui")
        .url("/openapi.json", ApiDoc::openapi())
        .into()
}

/// The bearer token from --auth-token / AUTH_TOKEN, or read from
/// --auth-token-file (trailing newline stripped). An empty token is an error,
/// so a misconfigured Secret can't silently disable authentication.
fn resolve_auth_token(token: Option<&str>, file: Option<&str>) -> Result<Option<String>, String> {
    let token = match (token, file) {
        (Some(token), _) => token.to_string(),
        (None, Some(path)) => std::fs::read_to_string(path)
            .map_err(|e| format!("can't read --auth-token-file {path}: {e}"))?
            .trim_end_matches(['\r', '\n'])
            .to_string(),
        (None, None) => return Ok(None),
    };
    if token.is_empty() {
        return Err("the auth token is empty".to_string());
    }
    Ok(Some(token))
}

/// HTTP server settings from the CLI.
struct HttpOptions {
    auth_token: Option<String>,
    origin_policy: http_security::OriginPolicy,
    max_request_bytes: usize,
    request_timeout: Duration,
}

fn build_router(
    server: impl Into<Server>,
    options: HttpOptions,
    cache: ResponseCache,
) -> axum::Router {
    let state = Arc::new(server.into());
    let auth_state = AuthState {
        token: options.auth_token,
    };
    let cors = options.origin_policy.cors_layer();

    let router = axum::Router::new()
        .route("/mcp", axum::routing::post(handle_mcp_http))
        .route("/mcp/sse", axum::routing::post(handle_mcp_sse))
        .route("/healthz", axum::routing::get(healthz))
        .merge(docs_router())
        .layer(axum::middleware::from_fn_with_state(
            auth_state,
            auth_middleware,
        ))
        .layer(axum::Extension(cache))
        .layer(axum::extract::DefaultBodyLimit::max(
            options.max_request_bytes,
        ))
        // Host and cross-site checks run before authentication, so a
        // rebinding page can't even probe for a valid token.
        .layer(axum::middleware::from_fn_with_state(
            options.origin_policy,
            http_security::guard,
        ))
        .layer(tower_http::timeout::TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            options.request_timeout,
        ))
        .with_state(state);
    match cors {
        // Outermost, so preflights are answered before the other checks.
        Some(cors) => router.layer(cors),
        None => router,
    }
}

async fn run_http(server: Server, listen: &str, options: HttpOptions, cache: ResponseCache) {
    let app = build_router(server, options, cache);

    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .expect("Failed to bind listener");

    tracing::info!("mcp-k8s HTTP server listening on {listen}");

    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await
    .expect("Server error");
}

async fn run_https(
    server: Server,
    listen: &str,
    cert_path: &str,
    key_path: &str,
    options: HttpOptions,
    cache: ResponseCache,
) {
    let app = build_router(server, options, cache);

    let config = axum_server::tls_rustls::RustlsConfig::from_pem_file(cert_path, key_path)
        .await
        .expect("Failed to load TLS cert/key");

    let addr: std::net::SocketAddr = listen.parse().expect("Invalid listen address");

    tracing::info!("mcp-k8s HTTPS server listening on {listen}");

    let handle = axum_server::Handle::new();
    let on_signal = handle.clone();
    tokio::spawn(async move {
        shutdown_signal().await;
        on_signal.graceful_shutdown(Some(Duration::from_secs(25)));
    });
    axum_server::bind_rustls(addr, config)
        .handle(handle)
        .serve(app.into_make_service_with_connect_info::<SocketAddr>())
        .await
        .expect("HTTPS server error");
}

#[utoipa::path(
    post,
    path = "/mcp",
    tag = "mcp",
    summary = "MCP JSON-RPC 2.0 endpoint (Streamable HTTP)",
    description = "Serves MCP protocol revisions 2026-07-28 and 2025-11-25. A request whose \
                   `params._meta` carries `io.modelcontextprotocol/protocolVersion` is served \
                   statelessly per 2026-07-28: server/discover, tools/list, tools/call, \
                   resources/list, resources/templates/list, resources/read, prompts/list and \
                   prompts/get. It must also send the MCP-Protocol-Version and Mcp-Method \
                   headers, plus Mcp-Name for tools/call, resources/read and prompts/get. Any \
                   other request is served per 2025-11-25: initialize, notifications/initialized, \
                   ping, tools/list, tools/call, resources/list, resources/read, prompts/list and \
                   prompts/get.",
    request_body(content = JsonRpcRequest, content_type = "application/json"),
    responses(
        (status = 200, description = "JSON-RPC response", body = JsonRpcResponse),
        (status = 202, description = "2026-07-28 notification accepted (no body)"),
        (status = 400, description = "2026-07-28 request rejected: a header that disagrees with \
                                      the body, an unsupported protocol version or invalid `_meta`",
         body = JsonRpcResponse),
        (status = 404, description = "2026-07-28 request for a method this server doesn't serve",
         body = JsonRpcResponse),
    )
)]
async fn handle_mcp_http(
    State(server): State<Arc<Server>>,
    peer: Option<axum::Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Json(request): Json<JsonRpcRequest>,
) -> Response {
    let ctx = RequestContext::http(peer.map(|e| e.0 .0), &headers);
    http_reply(dispatch(&server, request, &ctx).await)
}

/// A [`Reply`] as an HTTP response: the JSON-RPC response with its status,
/// or `202 Accepted` with no body for a dropped notification.
fn http_reply(reply: Reply) -> Response {
    match reply.response {
        Some(response) => (
            reply.status,
            [(header::CONTENT_TYPE, "application/json")],
            Json(response),
        )
            .into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

#[utoipa::path(
    get,
    path = "/healthz",
    tag = "health",
    summary = "Health check",
    description = "Returns 200 OK when the server is running.",
    responses(
        (status = 200, description = "Server is healthy", body = String, example = json!("ok")),
    )
)]
async fn healthz() -> &'static str {
    "ok"
}

// ---------------------------------------------------------------------------
// SSE transport
// ---------------------------------------------------------------------------

async fn handle_mcp_sse(
    State(server): State<Arc<Server>>,
    peer: Option<axum::Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Json(request): Json<JsonRpcRequest>,
) -> Response {
    let ctx = RequestContext::http(peer.map(|e| e.0 .0), &headers);
    let reply = dispatch(&server, request, &ctx).await;
    // Rejections, method not found and dropped notifications get the same
    // plain response as on /mcp.
    let Some(response) = reply
        .response
        .as_ref()
        .filter(|_| reply.status == StatusCode::OK)
    else {
        return http_reply(reply);
    };
    let json = serde_json::to_string(response).unwrap_or_default();

    let events = vec![
        Ok::<_, std::convert::Infallible>(Event::default().data(json).event("message")),
        Ok(Event::default().data("").event("done")),
    ];

    Sse::new(stream::iter(events))
        .keep_alive(
            axum::response::sse::KeepAlive::new().interval(std::time::Duration::from_secs(15)),
        )
        .into_response()
}

// ---------------------------------------------------------------------------
// Shared dispatch
// ---------------------------------------------------------------------------

/// The transport a request arrived on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Transport {
    #[default]
    Stdio,
    Http,
}

/// What the transport knows about a request, beyond the JSON-RPC message.
#[derive(Default)]
struct RequestContext {
    transport: Transport,
    peer: Option<SocketAddr>,
    /// W3C trace context from the HTTP `traceparent`/`tracestate` headers.
    http_trace: Option<W3cTraceContext>,
    /// The negotiated MCP version: the `MCP-Protocol-Version` header over
    /// HTTP, or the `initialize` result on stdio.
    protocol_version: Option<String>,
    /// The client from `initialize`. Only stdio has a session to keep it in;
    /// mcp-k8s doesn't issue `Mcp-Session-Id` over HTTP.
    session_client: Option<ClientInfo>,
    /// The HTTP request headers, checked against 2026-07-28 request bodies.
    /// `None` on stdio.
    http_headers: Option<HeaderMap>,
}

impl RequestContext {
    fn http(peer: Option<SocketAddr>, headers: &HeaderMap) -> Self {
        let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
        Self {
            transport: Transport::Http,
            peer,
            http_trace: header("traceparent")
                .and_then(|tp| W3cTraceContext::from_parts(tp, header("tracestate"))),
            protocol_version: header("mcp-protocol-version")
                .filter(|v| telemetry::valid_protocol_version(v))
                .map(str::to_string),
            session_client: None,
            http_headers: Some(headers.clone()),
        }
    }

    /// Whether the `MCP-Protocol-Version` header names a 2026-07-28 revision.
    fn header_names_modern_version(&self) -> bool {
        self.http_headers
            .as_ref()
            .and_then(|h| h.get(streamable_http::MCP_PROTOCOL_VERSION_HEADER))
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| revision::is_modern_version(v.trim()))
    }
}

/// The MCP extensions the binary serves: the Skills extension with the
/// bundled skills.
fn default_extensions() -> Extensions {
    Extensions::new().with(SkillRegistry::bundled())
}

/// What the binary serves: the clusters, the MCP extensions, and the
/// capabilities they add up to.
struct Server {
    manager: ClusterManager,
    /// 2026-07-28 only: offered every request the core methods don't serve
    /// and every `resources/read` of a URI that isn't `k8s://`, and they add
    /// resources to `resources/list`.
    extensions: Extensions,
    /// The core capabilities, as `initialize` (2025-11-25) has always
    /// declared them.
    capabilities: ServerCapabilities,
    /// The core capabilities plus the extensions, for `server/discover`.
    discover_capabilities: ServerCapabilities,
}

impl Server {
    fn new(manager: ClusterManager, extensions: Extensions) -> Self {
        let capabilities = ServerCapabilities::new()
            .with("tools", serde_json::json!({}))
            .with("resources", serde_json::json!({}))
            .with("prompts", serde_json::json!({}));
        let discover_capabilities = extensions.declare(capabilities.clone());
        Self {
            manager,
            extensions,
            capabilities,
            discover_capabilities,
        }
    }
}

impl From<ClusterManager> for Server {
    /// The server `main` builds: [`default_extensions`].
    fn from(manager: ClusterManager) -> Self {
        Self::new(manager, default_extensions())
    }
}

/// This server's identity (`serverInfo`).
fn server_info() -> Implementation {
    Implementation::new("mcp-k8s", env!("CARGO_PKG_VERSION"))
}

/// What a transport sends back for one message.
struct Reply {
    /// `None` for a notification the server dropped: stdio writes nothing and
    /// HTTP answers `202 Accepted`.
    response: Option<JsonRpcResponse>,
    /// The HTTP status. Always `200` for 2025-11-25 requests.
    status: StatusCode,
}

impl Reply {
    fn ok(response: JsonRpcResponse) -> Self {
        Self {
            response: Some(response),
            status: StatusCode::OK,
        }
    }
}

/// How a message is served.
enum Route {
    /// A notification the server accepts and drops: a 2026-07-28 one (none
    /// needs handling), or `notifications/cancelled` (requests run to
    /// completion one at a time on stdio, and HTTP cancels by closing the
    /// stream). Other notifications are 2025-11-25 traffic, served as before.
    Drop,
    /// Rejected before dispatch (2026-07-28 checks).
    Rejected(Rejection),
    /// 2025-11-25: the `initialize` handshake and everything before
    /// 2026-07-28.
    Legacy,
    /// 2026-07-28, described by the request's own `_meta`.
    Modern(RequestMeta),
}

fn route(request: &JsonRpcRequest, ctx: &RequestContext) -> Route {
    if request.id.is_none() {
        let modern =
            revision::has_modern_envelope(&request.params) || ctx.header_names_modern_version();
        return if modern || request.method == "notifications/cancelled" {
            Route::Drop
        } else {
            Route::Legacy
        };
    }
    match revision::classify_request(&request.method, &request.params, ctx.http_headers.as_ref()) {
        Ok(Era::Legacy) => Route::Legacy,
        Ok(Era::Modern(meta)) => Route::Modern(meta),
        Err(rejection) => Route::Rejected(rejection),
    }
}

async fn dispatch(server: &Server, request: JsonRpcRequest, ctx: &RequestContext) -> Reply {
    let started = Instant::now();
    let method = request.method.as_str();
    // Span names may only contain names we serve: a client-supplied tool or
    // prompt name is unbounded.
    let target = match method {
        "tools/call" => request.params["name"]
            .as_str()
            .filter(|t| telemetry::is_known_tool(t)),
        "prompts/get" => request.params["name"]
            .as_str()
            .filter(|p| PROMPTS.contains(p)),
        _ => None,
    };
    let span = telemetry::server_span(method, target);
    span.record(
        semconv::MCP_K8S_REQUEST_ID,
        Uuid::new_v4().to_string().as_str(),
    );
    let route = route(&request, ctx);
    record_request(&span, &server.manager, &request, ctx, &route).await;
    // The remote parent must be set before the span is first entered, and
    // reading the trace id starts the span, so this order matters.
    otel::set_remote_parent(
        &span,
        W3cTraceContext::from_meta(&request.params).as_ref(),
        ctx.http_trace.as_ref(),
    );
    otel::record_trace_id(&span);

    let request_span = span.clone();
    async {
        tracing::debug!("processing request");

        let rejected = matches!(route, Route::Rejected(_));
        let (reply, tool_call_reported) = match route {
            Route::Drop => (
                Reply {
                    response: None,
                    status: StatusCode::ACCEPTED,
                },
                false,
            ),
            Route::Rejected(rejection) => (
                Reply {
                    response: Some(error_response_with(&request, rejection.error)),
                    status: rejection.status,
                },
                false,
            ),
            Route::Legacy => serve_legacy(server, &request, &request_span).await,
            Route::Modern(meta) => serve_modern(server, &request, &meta).await,
        };

        let error = reply.response.as_ref().and_then(|r| r.error.as_ref());
        if let Some(error) = error {
            telemetry::record_rpc_status(&request_span, i64::from(error.code));
        }
        // A ToolCall already emitted this request's metric and log events.
        if !tool_call_reported {
            let error_type = error.map(|e| {
                // A tools/call that got past the checks fails only for an
                // unknown tool; tool errors are results.
                if method == "tools/call" && !rejected {
                    semconv::error_type::UNKNOWN_TOOL.to_string()
                } else {
                    e.code.to_string()
                }
            });
            telemetry::finish_operation(method, started.elapsed(), error_type.as_deref());
        }
        reply
    }
    .instrument(span)
    .await
}

/// Serve a 2025-11-25 request, exactly as before 2026-07-28 support (no
/// extensions). Returns the reply and whether a [`ToolCall`] reported the
/// request.
async fn serve_legacy(server: &Server, request: &JsonRpcRequest, span: &Span) -> (Reply, bool) {
    let params = &request.params;
    let (response, tool_call_reported) = match request.method.as_str() {
        "initialize" => (handle_initialize(server, request, span), false),
        "notifications/initialized" => (success_response(request, serde_json::json!({})), false),
        "ping" => (success_response(request, serde_json::json!({})), false),
        "tools/list" => (
            legacy_response(request, tools_list(&server.manager).await),
            false,
        ),
        "tools/call" => {
            let (outcome, reported) = tools_call(&server.manager, params).await;
            (legacy_response(request, outcome), reported)
        }
        "resources/list" => (success_response(request, legacy_resources_list()), false),
        "resources/read" => (
            legacy_response(request, resources_read(server, params, None).await),
            false,
        ),
        "prompts/list" => (success_response(request, prompts_list().result), false),
        "prompts/get" => (legacy_response(request, prompts_get(params)), false),
        // Extensions are 2026-07-28 only.
        _ => (method_not_found(request), false),
    };
    (Reply::ok(response), tool_call_reported)
}

/// Serve a 2026-07-28 request: no session, `resultType` and `serverInfo` on
/// every result, caching hints on cacheable ones, no `-32000` codes, and the
/// HTTP status the revision gives each outcome. `initialize`, `ping`,
/// `logging/setLevel` and `resources/(un)subscribe` don't exist here:
/// they're method not found (`404`) like any unknown method.
async fn serve_modern(
    server: &Server,
    request: &JsonRpcRequest,
    meta: &RequestMeta,
) -> (Reply, bool) {
    let params = &request.params;
    let method = request.method.as_str();
    let (outcome, tool_call_reported) = match method {
        "server/discover" => (
            Ok(MethodResult::cacheable(
                discover_result(server),
                STATIC_CACHE,
            )),
            false,
        ),
        "tools/list" => (
            tools_list(&server.manager).await.map_err(Failure::modern),
            false,
        ),
        "tools/call" => {
            let (outcome, reported) = tools_call(&server.manager, params).await;
            (outcome.map_err(Failure::modern), reported)
        }
        // The k8s:// URIs are templates, not resources (resources/templates/list
        // has them): the extensions' resources (SKILL.md files) are the list.
        "resources/list" => (
            Ok(MethodResult::cacheable(
                serde_json::json!({ "resources": server.extensions.resources() }),
                STATIC_CACHE,
            )),
            false,
        ),
        "resources/templates/list" => (
            Ok(MethodResult::cacheable(resource_templates(), STATIC_CACHE)),
            false,
        ),
        "resources/read" => (
            resources_read(server, params, Some(meta))
                .await
                .map_err(Failure::modern),
            false,
        ),
        "prompts/list" => (Ok(prompts_list()), false),
        "prompts/get" => (prompts_get(params).map_err(Failure::modern), false),
        method => {
            let offered = ExtensionRequest::new(method, params, Some(meta));
            match server.extensions.handle(offered).await {
                Some(outcome) => (outcome, false),
                None => (Err(JsonRpcError::method_not_found(method)), false),
            }
        }
    };
    let reply = match outcome {
        Ok(mut result) => {
            // Every cacheable result carries hints, whoever produced it.
            if revision::is_cacheable_method(method) && result.cache.is_none() {
                result.cache = Some(CacheHint::default());
            }
            Reply::ok(success_response(
                request,
                result.into_complete(&server_info()),
            ))
        }
        Err(error) => Reply {
            status: streamable_http::status_for_error(error.code),
            response: Some(error_response_with(request, error)),
        },
    };
    (reply, tool_call_reported)
}

/// Record what the transport and the message say about a request.
async fn record_request(
    span: &Span,
    manager: &ClusterManager,
    request: &JsonRpcRequest,
    ctx: &RequestContext,
    route: &Route,
) {
    let id = match &request.id {
        Some(serde_json::Value::Number(n)) => Some(n.to_string()),
        Some(serde_json::Value::String(s)) => Some(clip(s, 128)),
        _ => None,
    };
    if let Some(id) = id {
        span.record(semconv::JSONRPC_REQUEST_ID, id.as_str());
    }
    match ctx.transport {
        Transport::Stdio => {
            span.record(semconv::NETWORK_TRANSPORT, "pipe");
        }
        Transport::Http => {
            span.record(semconv::NETWORK_TRANSPORT, "tcp");
            span.record(semconv::NETWORK_PROTOCOL_NAME, "http");
        }
    }
    if let Some(peer) = ctx.peer {
        span.record(semconv::CLIENT_ADDRESS, peer.ip().to_string().as_str());
        span.record(semconv::CLIENT_PORT, i64::from(peer.port()));
    }
    if let Route::Modern(meta) = route {
        // Each 2026-07-28 request describes itself.
        let client = ClientInfo::from_meta(meta);
        if let Some(version) = &client.protocol_version {
            span.record(semconv::MCP_PROTOCOL_VERSION, version.as_str());
        }
        client.record(span);
    } else {
        // initialize records the version it negotiates itself.
        if request.method != "initialize" {
            if let Some(version) = &ctx.protocol_version {
                span.record(semconv::MCP_PROTOCOL_VERSION, version.as_str());
            }
        }
        if let Some(client) = &ctx.session_client {
            client.record(span);
        }
    }
    if matches!(request.method.as_str(), "tools/call" | "resources/read") {
        // A context name only means something with --contexts. Without it the
        // cluster is called "default"; single-cluster deployments should set
        // k8s.cluster.name as a resource attribute (OTEL_RESOURCE_ATTRIBUTES).
        let name = manager.active_name().await;
        if name != "default" || manager.list_clusters().await.len() > 1 {
            span.record(semconv::K8S_CLUSTER_NAME, name.as_str());
        }
    }
    if request.method == "resources/read" {
        if let Some(uri) = request.params["uri"].as_str() {
            span.record(semconv::MCP_RESOURCE_URI, clip(uri, 256).as_str());
        }
    }
}

/// `s` without control characters, cut to at most `max` bytes.
fn clip(s: &str, max: usize) -> String {
    let mut out = String::new();
    for c in s.chars().filter(|c| !c.is_control()) {
        if out.len() + c.len_utf8() > max {
            break;
        }
        out.push(c);
    }
    out
}

// ---------------------------------------------------------------------------
// Method handlers, shared by both revisions
// ---------------------------------------------------------------------------

/// Why a handler failed, reported per revision.
enum Failure {
    /// No active cluster.
    NoCluster,
    /// A `resources/read` that couldn't be served.
    Read { uri: String, error: ReadFailure },
    /// An error both revisions report alike (unknown tool or prompt).
    Rpc(JsonRpcError),
}

/// Why reading a URI failed.
enum ReadFailure {
    /// Not a `k8s://` URI (and no extension serves it).
    NotOurs(String),
    /// A `k8s://` URI that names no resource type this server reads.
    BadUri(String),
    /// The object lookup failed.
    Object(GetObjectError),
}

impl ReadFailure {
    fn message(&self) -> &str {
        match self {
            Self::NotOurs(m) | Self::BadUri(m) => m,
            Self::Object(e) => e.message(),
        }
    }
}

impl Failure {
    /// The 2025-11-25 error, as the server has always reported it.
    fn legacy(self) -> JsonRpcError {
        match self {
            Self::NoCluster => JsonRpcError::new(-32000, "no active cluster configured"),
            Self::Read { error, .. } => JsonRpcError::new(-32000, error.message()),
            Self::Rpc(error) => error,
        }
    }

    /// The 2026-07-28 error. That revision leaves `-32000` to `-32019` to
    /// legacy use, and a resource that can't be served is `-32602` with its
    /// URI.
    fn modern(self) -> JsonRpcError {
        match self {
            Self::NoCluster => JsonRpcError::internal_error("no active cluster configured"),
            Self::Read { uri, error } => match error {
                ReadFailure::NotOurs(_) | ReadFailure::Object(GetObjectError::NotFound(_)) => {
                    JsonRpcError::resource_not_found(&uri)
                }
                ReadFailure::Object(GetObjectError::Failed(message)) => {
                    JsonRpcError::internal_error(message)
                }
                other => JsonRpcError::invalid_params(other.message())
                    .with_data(serde_json::json!({ "uri": uri })),
            },
            Self::Rpc(error) => error,
        }
    }
}

/// A 2025-11-25 response for a handler outcome.
fn legacy_response(
    request: &JsonRpcRequest,
    outcome: Result<MethodResult, Failure>,
) -> JsonRpcResponse {
    match outcome {
        Ok(result) => success_response(request, result.result),
        Err(failure) => error_response_with(request, failure.legacy()),
    }
}

fn handle_initialize(server: &Server, request: &JsonRpcRequest, span: &Span) -> JsonRpcResponse {
    // Self-reported by the client: a label for telemetry, never an identity.
    let client = ClientInfo::from_initialize(&request.params);
    client.record(span);
    span.record(semconv::MCP_PROTOCOL_VERSION, PROTOCOL_VERSION);
    tracing::event!(
        tracing::Level::INFO,
        {
            { semconv::MCP_K8S_CLIENT_NAME } = client.name.as_deref(),
            { semconv::MCP_K8S_CLIENT_VERSION } = client.version.as_deref(),
            requested_protocol_version = client.protocol_version.as_deref(),
            { semconv::MCP_PROTOCOL_VERSION } = PROTOCOL_VERSION,
        },
        "client initialized"
    );
    success_response(
        request,
        serde_json::json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": server.capabilities.to_initialize_json(),
            "serverInfo": server_info(),
            "instructions": mcp_k8s::mcp::SERVER_INSTRUCTIONS
        }),
    )
}

/// The `server/discover` result (2026-07-28).
fn discover_result(server: &Server) -> serde_json::Value {
    DiscoverResult::new(server_info(), &server.discover_capabilities)
        .instructions(mcp_k8s::mcp::SERVER_INSTRUCTIONS)
        .cache(STATIC_CACHE)
        .to_json()
}

async fn tools_list(manager: &ClusterManager) -> Result<MethodResult, Failure> {
    let client = manager.active_client().await.ok_or(Failure::NoCluster)?;
    let tools = mcp_k8s::mcp::tool_definitions(client.permissions());
    Ok(MethodResult::cacheable(
        serde_json::json!({ "tools": tools }),
        STATIC_CACHE,
    ))
}

/// Run a `tools/call`. Returns the outcome and whether a [`ToolCall`]
/// reported the request (its metric and log events).
async fn tools_call(
    manager: &ClusterManager,
    params: &serde_json::Value,
) -> (Result<MethodResult, Failure>, bool) {
    let tool_name = params["name"].as_str().unwrap_or("");
    let args = &params["arguments"];

    let body = async {
        match tool_name {
            // Cluster management tools operate on the manager, not a K8s client.
            "list_clusters" | "switch_cluster" | "get_active_cluster" => {
                mcp_k8s::resources::cluster_mgmt::handle_tool(manager, tool_name, args).await
            }
            // All other tools need the active K8s client. handle_tool sees the
            // ToolCall below and reports into it rather than starting its own.
            _ => match manager.active_client().await {
                Some(client) => mcp_k8s::mcp::handle_tool(&client, tool_name, args).await,
                None => Some(Err("no active cluster configured".to_string())),
            },
        }
    };

    // One ToolCall per call of a tool the server knows, cluster tools
    // included. Unknown names get none: they would put arbitrary client input
    // on the metric.
    let (result, reported) = if telemetry::is_known_tool(tool_name) {
        let call = ToolCall::start(tool_name, args);
        let result = call.run(body).await;
        let reported = match &result {
            Some(r) => {
                call.finish(r);
                true
            }
            None => {
                call.abandon();
                false
            }
        };
        (result, reported)
    } else {
        // On the span only (spans tolerate it), never in its name or the metric.
        if !tool_name.is_empty() {
            Span::current().record(semconv::GEN_AI_TOOL_NAME, clip(tool_name, 128).as_str());
        }
        (body.await, false)
    };

    // MCP: a tool that ran and failed (including a refusal) is a successful
    // JSON-RPC response with `isError: true`, so the model sees the message.
    // An unknown tool is a protocol error: invalid params (-32602).
    let outcome = match result {
        Some(Ok(text)) => Ok(MethodResult::new(serde_json::json!({
            "content": [{ "type": "text", "text": text }]
        }))),
        Some(Err(e)) => Ok(MethodResult::new(serde_json::json!({
            "content": [{ "type": "text", "text": e }],
            "isError": true
        }))),
        None => Err(Failure::Rpc(JsonRpcError::invalid_params(format!(
            "Unknown tool: {tool_name}"
        )))),
    };
    (outcome, reported)
}

// ---------------------------------------------------------------------------
// MCP resources
// ---------------------------------------------------------------------------

/// The `k8s://` URI templates `resources/read` serves, with their names.
const RESOURCE_TEMPLATES: &[(&str, &str)] = &[
    ("k8s://{namespace}/pods/{name}", "Kubernetes Pod"),
    (
        "k8s://{namespace}/deployments/{name}",
        "Kubernetes Deployment",
    ),
    ("k8s://{namespace}/services/{name}", "Kubernetes Service"),
    (
        "k8s://{namespace}/configmaps/{name}",
        "Kubernetes ConfigMap",
    ),
    ("k8s://{namespace}/secrets/{name}", "Kubernetes Secret"),
    (
        "k8s://{namespace}/statefulsets/{name}",
        "Kubernetes StatefulSet",
    ),
    (
        "k8s://{namespace}/daemonsets/{name}",
        "Kubernetes DaemonSet",
    ),
    ("k8s://{namespace}/jobs/{name}", "Kubernetes Job"),
    ("k8s://{namespace}/cronjobs/{name}", "Kubernetes CronJob"),
    ("k8s://{namespace}/ingresses/{name}", "Kubernetes Ingress"),
    ("k8s://cluster/nodes/{name}", "Kubernetes Node"),
    ("k8s://cluster/namespaces/{name}", "Kubernetes Namespace"),
];

/// The 2025-11-25 `resources/list`: the URI templates, listed as resources
/// as they always were.
fn legacy_resources_list() -> serde_json::Value {
    let resources: Vec<serde_json::Value> = RESOURCE_TEMPLATES
        .iter()
        .map(|(uri, name)| serde_json::json!({"uri": uri, "name": name, "mimeType": "application/json"}))
        .collect();
    serde_json::json!({ "resources": resources })
}

/// The 2026-07-28 `resources/templates/list` result.
fn resource_templates() -> serde_json::Value {
    let templates: Vec<serde_json::Value> = RESOURCE_TEMPLATES
        .iter()
        .map(|(uri, name)| {
            serde_json::json!({"uriTemplate": uri, "name": name, "mimeType": "application/json"})
        })
        .collect();
    serde_json::json!({ "resourceTemplates": templates })
}

/// `resources/read`: `k8s://` URIs here; on 2026-07-28 (`meta` given) any
/// other URI is offered to the extensions first.
async fn resources_read(
    server: &Server,
    params: &serde_json::Value,
    meta: Option<&RequestMeta>,
) -> Result<MethodResult, Failure> {
    let uri = params["uri"].as_str().unwrap_or("");
    if let (Some(meta), false) = (meta, uri.starts_with("k8s://")) {
        let offered = ExtensionRequest::new("resources/read", params, Some(meta));
        if let Some(outcome) = server.extensions.handle(offered).await {
            return outcome.map_err(Failure::Rpc);
        }
    }
    let client = server
        .manager
        .active_client()
        .await
        .ok_or(Failure::NoCluster)?;
    let content = read_k8s_resource(&client, uri)
        .await
        .map_err(|error| Failure::Read {
            uri: uri.to_string(),
            error,
        })?;
    Ok(MethodResult::cacheable(
        serde_json::json!({
            "contents": [{"uri": uri, "mimeType": "application/json", "text": content}]
        }),
        LIVE_CACHE,
    ))
}

async fn read_k8s_resource(client: &K8sClient, uri: &str) -> Result<String, ReadFailure> {
    let stripped = uri.strip_prefix("k8s://").ok_or_else(|| {
        ReadFailure::NotOurs(format!(
            "invalid resource URI (must start with k8s://): {uri}"
        ))
    })?;
    let parts: Vec<&str> = stripped.split('/').collect();
    if parts.len() != 3 {
        return Err(ReadFailure::BadUri(format!(
            "invalid resource URI format: {uri}"
        )));
    }
    let (ns_or_cluster, resource_type, name) = (parts[0], parts[1], parts[2]);

    let (api_version, kind) = match resource_type {
        "pods" => ("v1", "Pod"),
        "deployments" => ("apps/v1", "Deployment"),
        "services" => ("v1", "Service"),
        "configmaps" => ("v1", "ConfigMap"),
        "secrets" => ("v1", "Secret"),
        "nodes" => ("v1", "Node"),
        "namespaces" => ("v1", "Namespace"),
        "statefulsets" => ("apps/v1", "StatefulSet"),
        "daemonsets" => ("apps/v1", "DaemonSet"),
        "jobs" => ("batch/v1", "Job"),
        "cronjobs" => ("batch/v1", "CronJob"),
        "ingresses" => ("networking.k8s.io/v1", "Ingress"),
        _ => {
            return Err(ReadFailure::BadUri(format!(
                "unsupported resource type: {resource_type}"
            )))
        }
    };

    let namespace = (ns_or_cluster != "cluster").then_some(ns_or_cluster);
    mcp_k8s::resources::generic::get_object_json(client, api_version, kind, name, namespace)
        .await
        .map_err(ReadFailure::Object)
}

// ---------------------------------------------------------------------------
// MCP prompts/list and prompts/get
// ---------------------------------------------------------------------------

fn prompts_list() -> MethodResult {
    MethodResult::cacheable(
        serde_json::json!({
            "prompts": [
                {
                    "name": "diagnose-pod",
                    "description": "Diagnose why a pod is failing or not ready",
                    "arguments": [
                        {"name": "namespace", "description": "Pod namespace", "required": true},
                        {"name": "pod_name", "description": "Pod name", "required": true}
                    ]
                },
                {
                    "name": "review-namespace-rbac",
                    "description": "Review RBAC configuration for a namespace",
                    "arguments": [
                        {"name": "namespace", "description": "Namespace to review", "required": true}
                    ]
                },
                {
                    "name": "cluster-health-check",
                    "description": "Check overall cluster health: nodes, system pods, resource pressure",
                    "arguments": []
                },
                {
                    "name": "resource-usage-report",
                    "description": "Summarize resource usage (CPU/memory) across pods in a namespace",
                    "arguments": [
                        {"name": "namespace", "description": "Namespace to report on", "required": true}
                    ]
                }
            ]
        }),
        STATIC_CACHE,
    )
}

fn prompts_get(params: &serde_json::Value) -> Result<MethodResult, Failure> {
    let prompt_name = params["name"].as_str().unwrap_or("");
    let args = &params["arguments"];

    let messages = match prompt_name {
        "diagnose-pod" => {
            let ns = args["namespace"].as_str().unwrap_or("default");
            let pod = args["pod_name"].as_str().unwrap_or("");
            vec![serde_json::json!({
                "role": "user",
                "content": {
                    "type": "text",
                    "text": format!(
                        "Diagnose the pod '{}' in namespace '{}'. \
                         Use the get_pod tool to check its current status and conditions. \
                         Use get_pod_logs to retrieve recent container logs and look for errors. \
                         Use get_events with the namespace '{}' and resource_name '{}' to \
                         check for Warning events (e.g. FailedScheduling, CrashLoopBackOff, \
                         ImagePullBackOff). Identify the root cause and suggest a concrete fix.",
                        pod, ns, ns, pod
                    )
                }
            })]
        }
        "review-namespace-rbac" => {
            let ns = args["namespace"].as_str().unwrap_or("default");
            vec![serde_json::json!({
                "role": "user",
                "content": {
                    "type": "text",
                    "text": format!(
                        "Review the RBAC configuration for namespace '{}'. \
                         Use list_roles to list all Roles in the namespace. \
                         Use list_rolebindings to list all RoleBindings. \
                         Use list_clusterroles and list_clusterrolebindings to check \
                         cluster-level permissions that may apply. \
                         Use list_serviceaccounts to enumerate service accounts in the namespace. \
                         Identify any overly permissive bindings, unused roles, or security concerns.",
                        ns
                    )
                }
            })]
        }
        "cluster-health-check" => {
            vec![serde_json::json!({
                "role": "user",
                "content": {
                    "type": "text",
                    "text": "Perform a cluster health check. \
                         Use list_nodes to check node status, conditions, and resource pressure \
                         (MemoryPressure, DiskPressure, PIDPressure). \
                         Use list_namespaces to list all namespaces. \
                         Use list_pods in the 'kube-system' namespace to verify system pods are \
                         running. Use get_events in 'kube-system' to check for recent warnings. \
                         Summarize the overall cluster health and flag any issues."
                }
            })]
        }
        "resource-usage-report" => {
            let ns = args["namespace"].as_str().unwrap_or("default");
            vec![serde_json::json!({
                "role": "user",
                "content": {
                    "type": "text",
                    "text": format!(
                        "Generate a resource usage report for namespace '{}'. \
                         Use get_metrics with namespace '{}' to retrieve CPU and memory usage \
                         for all pods. Use list_pods in namespace '{}' to get resource requests \
                         and limits for each container. Compare actual usage against \
                         requests/limits. Identify pods that are over-provisioned or \
                         under-provisioned and suggest right-sizing adjustments.",
                        ns, ns, ns
                    )
                }
            })]
        }
        _ => {
            return Err(Failure::Rpc(JsonRpcError::invalid_params(format!(
                "unknown prompt: {prompt_name}"
            ))));
        }
    };

    Ok(MethodResult::new(serde_json::json!({
        "description": format!("Prompt: {prompt_name}"),
        "messages": messages
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower::ServiceExt;

    async fn get(path: &str) -> (axum::http::StatusCode, String) {
        let response = docs_router::<()>()
            .oneshot(
                axum::http::Request::get(path)
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    #[tokio::test]
    async fn openapi_json_documents_the_mcp_endpoints() {
        let (status, body) = get("/openapi.json").await;
        assert_eq!(status, axum::http::StatusCode::OK);
        let spec: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(spec["info"]["version"], env!("CARGO_PKG_VERSION"));
        assert!(spec["paths"]["/mcp"].is_object(), "{spec}");
        assert!(spec["paths"]["/healthz"].is_object(), "{spec}");
        assert!(spec["components"]["schemas"]["JsonRpcRequest"].is_object());
    }

    #[tokio::test]
    async fn swagger_ui_is_served() {
        let (status, body) = get("/swagger-ui/index.html").await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert!(body.contains("swagger"), "{body}");
    }
}

// ---------------------------------------------------------------------------
// Telemetry tests: the real dispatch path into in-memory OTel exporters
// ---------------------------------------------------------------------------

#[cfg(test)]
mod telemetry_tests {
    use std::collections::HashMap;

    use http::{Request as HttpRequest, Response as HttpResponse};
    use kube::client::Body;
    use opentelemetry::trace::{SpanId, SpanKind, Status, TraceId};
    use opentelemetry::Value;
    use opentelemetry_sdk::logs::{InMemoryLogExporter, SdkLoggerProvider};
    use opentelemetry_sdk::metrics::data::{AggregatedMetrics, MetricData};
    use opentelemetry_sdk::metrics::{InMemoryMetricExporter, PeriodicReader, SdkMeterProvider};
    use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider, SpanData};
    use serde_json::json;
    use tracing::instrument::WithSubscriber;

    use super::*;

    const TRACEPARENT: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
    const HTTP_TRACEPARENT: &str = "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01";

    struct Harness {
        spans: InMemorySpanExporter,
        metrics: InMemoryMetricExporter,
        logs: InMemoryLogExporter,
        pipeline: otel::Pipeline,
        dispatch: tracing::Dispatch,
    }

    /// The production layers (`otel::Pipeline::layers`) over in-memory
    /// exporters, with the binary's metric view.
    fn harness() -> Harness {
        init_test_tracing();
        let spans = InMemorySpanExporter::default();
        let metrics = InMemoryMetricExporter::default();
        let logs = InMemoryLogExporter::default();
        let pipeline = otel::Pipeline::from_providers(
            Some(
                SdkTracerProvider::builder()
                    .with_simple_exporter(spans.clone())
                    .build(),
            ),
            Some(
                SdkMeterProvider::builder()
                    .with_reader(PeriodicReader::builder(metrics.clone()).build())
                    .with_view(otel::duration_view)
                    .build(),
            ),
            Some(
                SdkLoggerProvider::builder()
                    .with_simple_exporter(logs.clone())
                    .build(),
            ),
        );
        let dispatch =
            tracing::Dispatch::new(tracing_subscriber::registry().with(pipeline.layers()));
        Harness {
            spans,
            metrics,
            logs,
            pipeline,
            dispatch,
        }
    }

    /// A cluster whose API answers `GET /api/v1/namespaces` and 404s
    /// everything else.
    async fn manager(perms: ActionPermissions) -> ClusterManager {
        let (svc, mut handle) = tower_test::mock::pair::<HttpRequest<Body>, HttpResponse<Body>>();
        tokio::spawn(async move {
            while let Some((req, send)) = handle.next_request().await {
                let (status, body) = if req.uri().path() == "/api/v1/namespaces" {
                    (
                        200,
                        json!({"apiVersion": "v1", "kind": "NamespaceList", "metadata": {},
                               "items": [{"metadata": {"name": "default"}}]}),
                    )
                } else {
                    (
                        404,
                        json!({"kind": "Status", "apiVersion": "v1", "metadata": {},
                               "status": "Failure", "message": "not found",
                               "reason": "NotFound", "code": 404}),
                    )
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
        let client = K8sClient::new(kube::Client::new(svc, "default"), vec![], perms);
        ClusterManager::new(client, "test-cluster".to_string()).await
    }

    fn request(value: serde_json::Value) -> JsonRpcRequest {
        serde_json::from_value(value).unwrap()
    }

    async fn run(
        h: &Harness,
        manager: &ClusterManager,
        req: JsonRpcRequest,
        ctx: &RequestContext,
    ) -> JsonRpcResponse {
        let server = Server::from(manager.clone());
        let reply = dispatch(&server, req, ctx)
            .with_subscriber(h.dispatch.clone())
            .await;
        h.pipeline.force_flush();
        reply.response.expect("a request gets a response")
    }

    fn server_spans(h: &Harness) -> Vec<SpanData> {
        h.spans
            .get_finished_spans()
            .unwrap()
            .into_iter()
            .filter(|s| s.span_kind == SpanKind::Server)
            .collect()
    }

    /// The span's attributes. Fails if a key was recorded twice: the SDK
    /// exports every value, so a double `record` is a bug.
    fn attrs(span: &SpanData) -> HashMap<String, Value> {
        let mut map = HashMap::new();
        for kv in &span.attributes {
            let dup = map.insert(kv.key.to_string(), kv.value.clone());
            assert!(dup.is_none(), "{} recorded twice on {}", kv.key, span.name);
        }
        map
    }

    fn s(v: &str) -> Value {
        Value::from(v.to_string())
    }

    /// Every `mcp.server.operation.duration` data point, as (count,
    /// attributes), from the latest export (temporality is cumulative, so it
    /// holds every series).
    fn duration_points(h: &Harness) -> Vec<(u64, HashMap<String, String>)> {
        let mut points = Vec::new();
        let exports = h.metrics.get_finished_metrics().unwrap();
        if let Some(rm) = exports.last() {
            for sm in rm.scope_metrics() {
                for m in sm.metrics() {
                    if m.name() != semconv::MCP_SERVER_OPERATION_DURATION {
                        continue;
                    }
                    assert_eq!(m.unit(), "s");
                    let AggregatedMetrics::F64(MetricData::Histogram(hist)) = m.data() else {
                        panic!("{} is not an f64 histogram", m.name());
                    };
                    for dp in hist.data_points() {
                        let bounds: Vec<f64> = dp.bounds().collect();
                        assert_eq!(bounds, semconv::MCP_SERVER_OPERATION_DURATION_BUCKETS);
                        points.push((
                            dp.count(),
                            dp.attributes()
                                .map(|kv| (kv.key.to_string(), kv.value.to_string()))
                                .collect(),
                        ));
                    }
                }
            }
        }
        points
    }

    #[tokio::test]
    async fn tools_call_yields_one_server_span_one_point_one_log() {
        let h = harness();
        let manager = manager(ActionPermissions::default()).await;
        let response = run(
            &h,
            &manager,
            request(json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call",
                           "params": {"name": "list_namespaces", "arguments": {}}})),
            &RequestContext::default(),
        )
        .await;
        assert!(
            response.error.is_none(),
            "{:?}",
            response.error.map(|e| e.message)
        );

        let spans = server_spans(&h);
        assert_eq!(spans.len(), 1, "exactly one SERVER span");
        let span = &spans[0];
        assert_eq!(span.name, "tools/call list_namespaces");
        assert_eq!(span.status, Status::Unset);
        let a = attrs(span);
        assert_eq!(a[semconv::MCP_METHOD_NAME], s("tools/call"));
        assert_eq!(a[semconv::GEN_AI_TOOL_NAME], s("list_namespaces"));
        assert_eq!(a[semconv::GEN_AI_OPERATION_NAME], s("execute_tool"));
        assert_eq!(a[semconv::MCP_K8S_ACTION], s("read"));
        assert_eq!(a[semconv::MCP_K8S_DECISION], s("allowed"));
        assert_eq!(a[semconv::MCP_K8S_OUTCOME], s("ok"));
        assert_eq!(a[semconv::JSONRPC_REQUEST_ID], s("7"));
        assert_eq!(a[semconv::NETWORK_TRANSPORT], s("pipe"));
        assert_eq!(a[semconv::K8S_CLUSTER_NAME], s("test-cluster"));
        assert_eq!(
            a[semconv::TRACE_ID],
            s(&span.span_context.trace_id().to_string())
        );
        assert!(a.contains_key(semconv::MCP_K8S_REQUEST_ID));
        assert!(!a.contains_key(semconv::ERROR_TYPE));
        assert!(!a.contains_key("otel.name") && !a.contains_key("otel.kind"));

        let points = duration_points(&h);
        assert_eq!(points.len(), 1, "exactly one histogram point: {points:?}");
        let (count, point) = &points[0];
        assert_eq!(*count, 1);
        let expected: HashMap<String, String> = [
            (semconv::MCP_METHOD_NAME, "tools/call"),
            (semconv::GEN_AI_TOOL_NAME, "list_namespaces"),
            (semconv::GEN_AI_OPERATION_NAME, "execute_tool"),
            (semconv::MCP_K8S_ACTION, "read"),
            (semconv::MCP_K8S_DECISION, "allowed"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        assert_eq!(point, &expected, "only low-cardinality attributes");

        let logs = h.logs.get_emitted_logs().unwrap();
        let finished: Vec<_> = logs
            .iter()
            .filter(|l| {
                l.record
                    .body()
                    .is_some_and(|b| format!("{b:?}").contains("tool call finished"))
            })
            .collect();
        assert_eq!(finished.len(), 1);
        let cx = finished[0]
            .record
            .trace_context()
            .expect("log has trace context");
        assert_eq!(cx.trace_id, span.span_context.trace_id());
        assert_eq!(cx.span_id, span.span_context.span_id());
    }

    #[tokio::test]
    async fn denied_call_sets_decision_rule_and_error_type() {
        let h = harness();
        let manager = manager(ActionPermissions::new(
            true,
            false,
            false,
            vec![],
            true,
            true,
        ))
        .await;
        let response = run(
            &h,
            &manager,
            request(json!({"jsonrpc": "2.0", "id": "a1", "method": "tools/call",
                           "params": {"name": "create_deployment",
                                      "arguments": {"namespace": "prod", "name": "web",
                                                    "image": "nginx", "env": {"PASSWORD": "hunter2"}}}})),
            &RequestContext::default(),
        )
        .await;
        // A refused tool call is a tool error (isError), not a JSON-RPC error.
        assert!(response.error.is_none());
        let result = response.result.as_ref().unwrap();
        assert_eq!(result["isError"], true);
        assert!(result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("not allowed"));

        let spans = server_spans(&h);
        let names: Vec<_> = h
            .spans
            .get_finished_spans()
            .unwrap()
            .iter()
            .map(|s| format!("{} {:?}", s.name, s.span_kind))
            .collect();
        assert_eq!(spans.len(), 1, "{names:?}");
        let a = attrs(&spans[0]);
        assert_eq!(a[semconv::MCP_K8S_DECISION], s("denied"));
        assert_eq!(a[semconv::MCP_K8S_DENIED_RULE], s("global:create"));
        assert_eq!(a[semconv::ERROR_TYPE], s("permission_denied"));
        assert!(!a.contains_key(semconv::RPC_STATUS_CODE));
        assert_eq!(a[semconv::MCP_K8S_ACTION], s("write"));
        assert_eq!(a[semconv::K8S_NAMESPACE_NAME], s("prod"));
        assert!(matches!(spans[0].status, Status::Error { .. }));
        let everything = format!("{:?}", h.spans.get_finished_spans().unwrap());
        assert!(!everything.contains("hunter2") && !everything.contains("PASSWORD"));

        let points = duration_points(&h);
        assert_eq!(points.len(), 1);
        assert_eq!(points[0].1[semconv::MCP_K8S_DECISION], "denied");
        assert_eq!(points[0].1[semconv::ERROR_TYPE], "permission_denied");
        assert!(!points[0].1.contains_key(semconv::MCP_K8S_DENIED_RULE));
    }

    #[tokio::test]
    async fn meta_traceparent_is_the_remote_parent() {
        let h = harness();
        let manager = manager(ActionPermissions::default()).await;
        run(
            &h,
            &manager,
            request(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                           "params": {"name": "list_namespaces", "arguments": {},
                                      "_meta": {"traceparent": TRACEPARENT}}})),
            &RequestContext::default(),
        )
        .await;
        let spans = server_spans(&h);
        assert_eq!(spans.len(), 1);
        let span = &spans[0];
        assert_eq!(
            span.span_context.trace_id(),
            TraceId::from_hex("4bf92f3577b34da6a3ce929d0e0e4736").unwrap()
        );
        assert_eq!(
            span.parent_span_id,
            SpanId::from_hex("00f067aa0ba902b7").unwrap()
        );
        assert!(span.parent_span_is_remote);
        assert!(span.links.is_empty());
    }

    #[tokio::test]
    async fn http_traceparent_is_the_fallback_and_a_link() {
        let h = harness();
        let manager = manager(ActionPermissions::default()).await;
        let mut headers = HeaderMap::new();
        headers.insert("traceparent", HTTP_TRACEPARENT.parse().unwrap());
        headers.insert("mcp-protocol-version", "2025-11-25".parse().unwrap());
        let ctx = RequestContext::http(Some("10.0.0.7:51000".parse().unwrap()), &headers);

        // Header only: it is the parent.
        run(
            &h,
            &manager,
            request(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})),
            &ctx,
        )
        .await;
        // Both: _meta is the parent, the header a link.
        run(
            &h,
            &manager,
            request(json!({"jsonrpc": "2.0", "id": 2, "method": "ping",
                           "params": {"_meta": {"traceparent": TRACEPARENT}}})),
            &ctx,
        )
        .await;

        let spans = server_spans(&h);
        assert_eq!(spans.len(), 2);
        let http_trace = TraceId::from_hex("0af7651916cd43dd8448eb211c80319c").unwrap();
        assert_eq!(spans[0].name, "tools/list");
        assert_eq!(spans[0].span_context.trace_id(), http_trace);
        let a = attrs(&spans[0]);
        assert_eq!(a[semconv::NETWORK_TRANSPORT], s("tcp"));
        assert_eq!(a[semconv::NETWORK_PROTOCOL_NAME], s("http"));
        assert_eq!(a[semconv::CLIENT_ADDRESS], s("10.0.0.7"));
        assert_eq!(a[semconv::CLIENT_PORT], Value::I64(51000));
        assert_eq!(a[semconv::MCP_PROTOCOL_VERSION], s("2025-11-25"));

        assert_eq!(spans[1].name, "ping");
        assert_eq!(
            spans[1].span_context.trace_id(),
            TraceId::from_hex("4bf92f3577b34da6a3ce929d0e0e4736").unwrap()
        );
        assert_eq!(spans[1].links.len(), 1);
        assert_eq!(spans[1].links[0].span_context.trace_id(), http_trace);

        // Non-tool requests: one point each, method (and error.type) only.
        let points = duration_points(&h);
        let methods: Vec<_> = points
            .iter()
            .map(|(_, p)| p[semconv::MCP_METHOD_NAME].clone())
            .collect();
        assert_eq!(methods.len(), 2, "{points:?}");
        assert!(
            methods.contains(&"tools/list".to_string()) && methods.contains(&"ping".to_string())
        );
        assert!(points.iter().all(|(_, p)| p.len() == 1));
    }

    #[tokio::test]
    async fn initialize_and_unknown_requests() {
        let h = harness();
        let manager = manager(ActionPermissions::default()).await;
        run(
            &h,
            &manager,
            request(json!({"jsonrpc": "2.0", "id": 0, "method": "initialize",
                           "params": {"protocolVersion": "2025-06-18",
                                      "clientInfo": {"name": "claude-code", "version": "2.1.0"}}})),
            &RequestContext::default(),
        )
        .await;
        run(
            &h,
            &manager,
            request(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                           "params": {"name": "no-such-tool-1234", "arguments": {}}})),
            &RequestContext::default(),
        )
        .await;
        run(
            &h,
            &manager,
            request(json!({"jsonrpc": "2.0", "id": 2, "method": "bogus/method"})),
            &RequestContext::default(),
        )
        .await;

        let spans = server_spans(&h);
        assert_eq!(spans.len(), 3);
        let init = attrs(&spans[0]);
        assert_eq!(spans[0].name, "initialize");
        assert_eq!(init[semconv::MCP_K8S_CLIENT_NAME], s("claude-code"));
        assert_eq!(init[semconv::MCP_K8S_CLIENT_VERSION], s("2.1.0"));
        assert_eq!(init[semconv::MCP_PROTOCOL_VERSION], s(PROTOCOL_VERSION));

        // An unknown tool never names the span or the metric.
        assert_eq!(spans[1].name, "tools/call");
        let unknown = attrs(&spans[1]);
        assert_eq!(unknown[semconv::ERROR_TYPE], s("unknown_tool"));
        assert_eq!(unknown[semconv::GEN_AI_TOOL_NAME], s("no-such-tool-1234"));
        assert_eq!(spans[2].name, "_OTHER");
        assert_eq!(attrs(&spans[2])[semconv::RPC_STATUS_CODE], s("-32601"));
        assert_eq!(
            spans[2].status,
            Status::Unset,
            "a caller mistake, not an error"
        );

        let points = duration_points(&h);
        assert_eq!(points.len(), 3, "{points:?}");
        let rendered = format!("{points:?}");
        assert!(!rendered.contains("no-such-tool-1234") && !rendered.contains("bogus"));
        assert!(rendered.contains("unknown_tool") && rendered.contains("_OTHER"));
    }

    #[tokio::test]
    async fn unknown_tools_are_invalid_params() {
        let h = harness();
        let manager = manager(ActionPermissions::default()).await;
        let response = run(
            &h,
            &manager,
            request(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                           "params": {"name": "no_such_tool", "arguments": {}}})),
            &RequestContext::default(),
        )
        .await;
        assert_eq!(response.error.as_ref().map(|e| e.code), Some(-32602));
    }

    /// v0.8.0 removed the Prometheus metrics `mcp_k8s_tool_calls_total`,
    /// `mcp_k8s_tool_call_duration_seconds` and `mcp_requests_total`, and
    /// `/metrics` with them (`metrics_endpoint_is_gone`). The requests that
    /// produced them (allowed and denied tool calls, other methods) export
    /// the semconv histogram and no other metric.
    #[tokio::test]
    async fn removed_prometheus_metrics_are_gone() {
        let h = harness();
        // Creates are disabled, so create_deployment is denied.
        let manager = manager(ActionPermissions::new(
            true,
            false,
            false,
            vec![],
            true,
            true,
        ))
        .await;
        for req in [
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                   "params": {"name": "list_namespaces", "arguments": {}}}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
                   "params": {"name": "create_deployment", "arguments": {}}}),
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"}),
        ] {
            run(&h, &manager, request(req), &RequestContext::default()).await;
        }

        let exports = h.metrics.get_finished_metrics().unwrap();
        let names: Vec<String> = exports
            .last()
            .into_iter()
            .flat_map(|rm| rm.scope_metrics())
            .flat_map(|sm| sm.metrics())
            .map(|m| m.name().to_string())
            .collect();
        assert_eq!(names, [semconv::MCP_SERVER_OPERATION_DURATION]);
    }

    // --- The HTTP router's protections, end to end through build_router ---

    #[test]
    fn auth_token_comes_from_the_flag_or_a_file() {
        assert_eq!(resolve_auth_token(None, None), Ok(None));
        assert_eq!(resolve_auth_token(Some("t"), None), Ok(Some("t".into())));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("token");
        std::fs::write(&path, "from-secret\n").unwrap();
        assert_eq!(
            resolve_auth_token(None, path.to_str()),
            Ok(Some("from-secret".into()))
        );
        std::fs::write(&path, "\n").unwrap();
        assert!(resolve_auth_token(None, path.to_str()).is_err());
        assert!(resolve_auth_token(Some(""), None).is_err());
        assert!(resolve_auth_token(None, Some("/nonexistent/token")).is_err());
    }

    async fn router_with(options: HttpOptions) -> axum::Router {
        init_test_tracing();
        build_router(
            manager(ActionPermissions::default()).await,
            options,
            ResponseCache::disabled(),
        )
    }

    fn options(token: Option<&str>, loopback: bool) -> HttpOptions {
        HttpOptions {
            auth_token: token.map(str::to_string),
            origin_policy: http_security::OriginPolicy::new(&[], &[], loopback),
            max_request_bytes: 1024,
            request_timeout: Duration::from_secs(30),
        }
    }

    fn tools_list(host: &str) -> axum::http::request::Builder {
        axum::http::Request::post("/mcp")
            .header(header::HOST, host)
            .header(header::CONTENT_TYPE, "application/json")
    }

    const TOOLS_LIST: &str = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;

    async fn status(
        router: axum::Router,
        req: axum::http::Request<axum::body::Body>,
    ) -> StatusCode {
        use tower::ServiceExt;
        router.oneshot(req).await.unwrap().status()
    }

    #[tokio::test]
    async fn router_requires_the_token_and_serves_mcp_with_it() {
        let router = router_with(options(Some("s3cret"), false)).await;
        let req = tools_list("mcp.internal:8080")
            .body(axum::body::Body::from(TOOLS_LIST))
            .unwrap();
        assert_eq!(status(router.clone(), req).await, StatusCode::UNAUTHORIZED);
        let req = tools_list("mcp.internal:8080")
            .header(header::AUTHORIZATION, "Bearer s3cret")
            .body(axum::body::Body::from(TOOLS_LIST))
            .unwrap();
        assert_eq!(status(router, req).await, StatusCode::OK);
    }

    #[tokio::test]
    async fn router_blocks_cross_site_posts_and_rebinding_hosts() {
        let router = router_with(options(None, false)).await;
        let req = tools_list("mcp.internal:8080")
            .header(header::ORIGIN, "https://attacker.example")
            .body(axum::body::Body::from(TOOLS_LIST))
            .unwrap();
        assert_eq!(status(router, req).await, StatusCode::FORBIDDEN);

        // Loopback listener: only loopback host names.
        let router = router_with(options(None, true)).await;
        let req = tools_list("rebind.attacker.example:8080")
            .body(axum::body::Body::from(TOOLS_LIST))
            .unwrap();
        assert_eq!(status(router.clone(), req).await, StatusCode::FORBIDDEN);
        let req = tools_list("localhost:8080")
            .body(axum::body::Body::from(TOOLS_LIST))
            .unwrap();
        assert_eq!(status(router, req).await, StatusCode::OK);
    }

    #[tokio::test]
    async fn router_rejects_oversized_bodies() {
        let router = router_with(options(None, false)).await;
        let big = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{{"pad":"{}"}}}}"#,
            "x".repeat(4096)
        );
        let req = tools_list("mcp.internal:8080")
            .body(axum::body::Body::from(big))
            .unwrap();
        assert_eq!(status(router, req).await, StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[tokio::test]
    async fn modern_requests_describe_themselves_on_the_span() {
        let h = harness();
        let manager = manager(ActionPermissions::default()).await;
        let response = run(
            &h,
            &manager,
            request(json!({"jsonrpc": "2.0", "id": 1, "method": "server/discover",
                           "params": {"_meta": {
                               "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                               "io.modelcontextprotocol/clientInfo": {"name": "modern-client", "version": "3.0"},
                               "io.modelcontextprotocol/clientCapabilities": {}}}})),
            &RequestContext::default(),
        )
        .await;
        assert!(response.error.is_none());

        let spans = server_spans(&h);
        assert_eq!(spans.len(), 1);
        // A 2026-07-28 method is named, not _OTHER.
        assert_eq!(spans[0].name, "server/discover");
        let a = attrs(&spans[0]);
        assert_eq!(a[semconv::MCP_PROTOCOL_VERSION], s("2026-07-28"));
        assert_eq!(a[semconv::MCP_K8S_CLIENT_NAME], s("modern-client"));
        assert_eq!(a[semconv::MCP_K8S_CLIENT_VERSION], s("3.0"));
        let points = duration_points(&h);
        assert_eq!(points.len(), 1);
        assert_eq!(points[0].1[semconv::MCP_METHOD_NAME], "server/discover");
    }

    #[tokio::test]
    async fn rejected_requests_record_their_code() {
        let h = harness();
        let manager = manager(ActionPermissions::default()).await;
        let response = run(
            &h,
            &manager,
            request(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                           "params": {"name": "list_namespaces", "arguments": {},
                                      "_meta": {
                                          "io.modelcontextprotocol/protocolVersion": "1900-01-01",
                                          "io.modelcontextprotocol/clientCapabilities": {}}}})),
            &RequestContext::default(),
        )
        .await;
        assert_eq!(response.error.as_ref().map(|e| e.code), Some(-32022));
        let spans = server_spans(&h);
        assert_eq!(spans.len(), 1);
        let a = attrs(&spans[0]);
        assert_eq!(a[semconv::RPC_STATUS_CODE], s("-32022"));
        // A rejected tools/call isn't an unknown tool.
        assert_eq!(a[semconv::ERROR_TYPE], s("-32022"));
        assert!(!a.contains_key(semconv::MCP_PROTOCOL_VERSION));
    }

    /// `/metrics` served only the Prometheus metrics removed in v0.8.0.
    #[tokio::test]
    async fn metrics_endpoint_is_gone() {
        let scrape = || {
            axum::http::Request::get("/metrics")
                .header(header::HOST, "mcp.internal:8080")
                .body(axum::body::Body::empty())
                .unwrap()
        };
        let router = router_with(options(None, false)).await;
        assert_eq!(status(router, scrape()).await, StatusCode::NOT_FOUND);
        // No longer exempt from the bearer token, like any other path.
        let router = router_with(options(Some("s3cret"), false)).await;
        assert_eq!(status(router, scrape()).await, StatusCode::UNAUTHORIZED);
    }
}

/// Install a global default subscriber for the binary's tests, once, before
/// any of them reaches a `tracing` callsite. Without it, a test running
/// `dispatch` with no subscriber can register a callsite as "never enabled"
/// at the moment a telemetry test installs its scoped one, and that test
/// then sees no span. Every test helper that dispatches calls it.
#[cfg(test)]
fn init_test_tracing() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let _ = tracing::subscriber::set_global_default(tracing_subscriber::registry());
    });
}

#[cfg(test)]
mod protocol_tests;
