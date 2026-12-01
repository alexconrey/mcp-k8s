# Introduction

**mcp-k8s** is a Kubernetes [Model Context Protocol (MCP)](https://modelcontextprotocol.io/) server written in Rust. It exposes Kubernetes cluster operations as MCP tools consumable by Claude Code and other MCP-compatible clients.

## What is mcp-k8s?

mcp-k8s bridges the gap between AI assistants and Kubernetes clusters. It translates natural-language requests from an MCP client into Kubernetes API calls, returning structured, token-efficient responses. Instead of raw Kubernetes JSON objects (which can be hundreds of lines), mcp-k8s returns focused summaries containing only the fields relevant to the caller.

## Key Features

- **210 tools** across 50 resource modules covering every GA Kubernetes resource type -- Deployments, Pods, Services, Ingresses, ConfigMaps, Secrets, StatefulSets, DaemonSets, CronJobs, Jobs, RBAC resources, Nodes, PVs, PVCs, HPAs, PDBs, NetworkPolicies, admission controllers, CSI resources, and more.
- **Two runtime modes** -- stdio for local use with Claude Code, and HTTP for in-cluster deployment as a Kubernetes pod.
- **SSE transport** -- `POST /mcp/sse` endpoint for Server-Sent Events streaming alongside the standard `POST /mcp` JSON-RPC endpoint.
- **MCP protocol revisions 2026-07-28 and 2025-11-25** -- stateless per-request `_meta`, `server/discover` and caching hints for 2026-07-28 clients, the `initialize` handshake for 2025-11-25 clients ([Protocol Support](./protocol.md)).
- **MCP resources** -- `resources/read` (and `resources/templates/list` on 2026-07-28) for direct resource access via `k8s://` URIs (pods, deployments, services, configmaps, secrets, statefulsets, daemonsets, jobs, cronjobs, ingresses, nodes, namespaces).
- **MCP prompts** -- Built-in diagnostic prompts (`diagnose-pod`, `review-namespace-rbac`, `cluster-health-check`, `resource-usage-report`) that guide the AI through multi-step investigation workflows.
- **Agent Skills** -- Two bundled playbooks, `troubleshoot-workload` and `safe-rollout`, and a skills engine in the library for the MCP Skills extension, so applications that embed mcp-k8s can serve them and their own. See [Skills](./skills.md).
- **Prometheus metrics** -- `GET /metrics` endpoint exposing `mcp_requests_total`, `mcp_k8s_tool_calls_total`, and `mcp_k8s_tool_call_duration_seconds` with per-tool labels.
- **Fine-grained permission controls** -- Global and per-resource flags to disable create, update, or delete operations. Read operations are always allowed. Disabled tools are filtered from `tools/list` responses and rejected in `tools/call`.
- **Namespace allowlisting** -- Restrict tool operations to a set of allowed namespaces.
- **Token-efficient responses** -- Focused summary and detail types strip irrelevant fields from Kubernetes API responses, reducing context window consumption.
- **Multi-cluster support** -- Load multiple kubeconfig contexts with `--contexts` and switch between clusters at runtime using `list_clusters`, `switch_cluster`, and `get_active_cluster` tools.
- **Watch/subscribe** -- `watch_resource` tool watches any resource type for ADDED, MODIFIED, and DELETED events over a configurable time window.
- **CRD discovery** -- `list_crds`, `get_crd`, `list_custom_resources`, `get_custom_resource`, `create_custom_resource`, `update_custom_resource`, and `delete_custom_resource` tools provide full lifecycle management of any installed CRD via dynamic API discovery.
- **Generic tools** -- `apply_manifest` (an unrestricted raw server-side apply, off unless the operator enables it) and `get_resource_json` work with any Kubernetes resource type, including CRDs.
- **Auth introspection** -- `whoami`, `can_i`, and `list_my_permissions` tools let the AI understand its own access level.
- **TLS and bearer token auth** -- Optional `--tls-cert`/`--tls-key` for HTTPS and `--auth-token` for bearer token authentication on the HTTP server.
- **Swagger UI** -- Interactive API documentation at `GET /swagger-ui` with OpenAPI spec at `GET /openapi.json`.
- **Structured JSON logging** -- `--log-format json` for production log aggregation, with one searchable line per request (tool, outcome, duration, decision, target).
- **OpenTelemetry** -- one SERVER span per MCP request, the `mcp.server.operation.duration` metric and logs over OTLP, named after the OpenTelemetry MCP conventions and with tool arguments redacted to an allowlist. See [Telemetry](./telemetry.md).

## Architecture

```
┌─────────────────┐     ┌──────────────────────────────────────────┐
│  Claude Code    │     │              mcp-k8s                     │
│  (MCP Client)   │────▶│                                          │
│                 │stdio│  ┌──────────┐    ┌───────────────────┐   │
└─────────────────┘     │  │ JSON-RPC │    │   Permissions     │   │
                        │  │ Dispatch │───▶│   Check           │   │
┌─────────────────┐     │  └──────────┘    └───────────────────┘   │
│  HTTP Client    │     │       │                    │              │
│  (in-cluster)   │────▶│       ▼                    ▼              │
│                 │http │  ┌──────────┐    ┌───────────────────┐   │
└─────────────────┘     │  │ Resource │    │   K8sClient       │   │
                        │  │ Modules  │───▶│   (kube-rs)       │──▶│ K8s API
┌─────────────────┐     │  │ (49)     │    └───────────────────┘   │
│  Prometheus     │────▶│  └──────────┘                            │
│                 │/metrics                                        │
└─────────────────┘     │  Endpoints:                              │
                        │  POST /mcp      — JSON-RPC               │
                        │  POST /mcp/sse  — SSE transport          │
                        │  GET  /healthz  — health check           │
                        │  GET  /metrics  — Prometheus             │
                        │  GET  /swagger-ui — API docs             │
                        └──────────────────────────────────────────┘
```

mcp-k8s is structured as both a library crate (`mcp_k8s`) and a binary crate (`mcp-k8s`):

```
src/
├── lib.rs              # Public API re-exports
├── main.rs             # Binary entry point (stdio and HTTP modes)
├── client.rs           # K8sClient — kube::Client wrapper with namespace allowlist
├── permissions.rs      # CRUD permission controls
├── error.rs            # Error types
├── types.rs            # Summary/detail structs for K8s resources
├── extract.rs          # K8s API objects → summary/detail extraction
├── mcp/
│   ├── protocol.rs     # JSON-RPC 2.0 types and helpers (with utoipa schemas)
│   ├── definitions.rs  # MCP tool inputSchema definitions (filtered by permissions)
│   ├── handlers.rs     # Tool dispatch (with permission checks)
│   └── tests.rs        # MCP dispatch and permission filtering tests
├── skills/             # Agent Skills over the MCP Skills extension (registry, manifests, handlers, lint)
└── resources/
    ├── mod.rs           # Aggregates all resource modules (tool_definitions + handle_tool)
    ├── deployment.rs    # Deployment tools (CRUD, scale, restart, rollback)
    ├── pod.rs           # Pod tools (CRUD, exec, evict, logs)
    ├── service.rs       # Service tools
    └── ...              # 46 resource modules total
```

The library crate can be embedded in other applications. The [deckwatch](https://github.com/alexconrey/deckwatch) project uses `mcp_k8s` as a dependency for shared Kubernetes tool implementations.

Library consumers depend with `default-features = false` and choose the k8s-openapi version feature in their own binary, e.g. `k8s-openapi = { version = "0.29", features = ["v1_33"] }`. The library doesn't enable one, because k8s-openapi allows only one `v1_*` feature per build.

## MCP Protocol

mcp-k8s speaks MCP protocol revisions [2026-07-28](https://modelcontextprotocol.io/specification/2026-07-28) and [2025-11-25](https://modelcontextprotocol.io/specification/2025-11-25) side by side, over JSON-RPC 2.0. A request that carries its protocol version in `params._meta` is served statelessly per 2026-07-28; `initialize` and everything else is served per 2025-11-25. See [Protocol Support](./protocol.md) for the details. It handles these methods:

| Method | Revisions | Description |
|--------|-----------|-------------|
| `server/discover` | 2026-07-28 | Supported versions, capabilities, instructions and server info |
| `initialize` | 2025-11-25 | Returns server info and capabilities (tools, resources, prompts) |
| `notifications/initialized` | 2025-11-25 | Acknowledges client initialization |
| `ping` | 2025-11-25 | Keepalive |
| `tools/list` | both | Returns all available tool definitions (filtered by permissions) |
| `tools/call` | both | Dispatches a tool call and returns the result |
| `resources/list` | both | 2025-11-25: lists the `k8s://` URI templates; 2026-07-28: lists the bundled skills' `SKILL.md` files |
| `resources/templates/list` | 2026-07-28 | Lists the `k8s://` URI templates |
| `resources/read` | both | Reads a specific Kubernetes resource by URI |
| `prompts/list` | both | Lists available diagnostic prompts |
| `prompts/get` | both | Returns prompt messages for a given prompt name |
| `skills/list`, `skills/get`, `resources/directory/read` | 2026-07-28 | The [Skills](./skills.md) extension: the bundled skills |

## Next Steps

- [Installation](./getting-started/installation.md) -- Build from source or pull the Docker image
- [Configuration](./getting-started/configuration.md) -- CLI args, environment variables, and permission flags
- [Quick Start](./getting-started/quickstart.md) -- Get up and running in minutes
- [Tools Reference](./tools/overview.md) -- Complete reference for all 210 tools
