# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project uses
[Semantic Versioning](https://semver.org/) (within 0.x, breaking changes bump
the minor version).

Every change that downstream consumers (for example deckwatch, which vendors
the `mcp_k8s` library by git tag) need ships in a tagged GitHub Release. The
release workflow refuses a tag that doesn't match `Cargo.toml`,
`helm/mcp-k8s/Chart.yaml`, and a section in this file.

## [Unreleased]

## [0.8.1] - 2026-12-01

### Added

- **`update_deployment` takes `annotations`: the Deployment's own
  (`metadata.annotations`).** Until now there was no typed way to change
  them on an existing Deployment: `pod_annotations` and
  `update_deployment_annotations` both change the pod template's. They
  merge: keys given are added or replaced, other keys are kept, and a `null`
  value removes that key. The pod template doesn't change, so no pods are
  replaced, and an update may set `annotations` alone. They go into the same
  strategic merge patch as every other field, so they get the same dry run,
  guardrail check and single write carrying the dry run's
  `resourceVersion`. `update_statefulset`, `update_daemonset` and
  `update_cronjob` take them too, since all four build their patch with the
  same helper (`resources::podspec::build_update_patch`, new public API).
  - For library users that intercept the write (deckwatch): the update
    patch may now carry `metadata.annotations`, with `null` values, next to
    `metadata.resourceVersion`. It's still one dry run followed by one
    strategic merge patch.

### Changed

- **Annotation descriptions say which object they change.**
  - `update_deployment_annotations` says it sets the pod template's
    annotations (`spec.template.metadata.annotations`), which rolls the
    pods, and points to `update_deployment`'s `annotations` for the
    Deployment's own. Its old description also said the map replaced the
    whole set and that an empty object cleared it. The tool has always sent a
    strategic merge patch, which merges, so it now says that keys left out
    are kept and that it can't remove a key. Its behaviour is unchanged.
  - The workload tools' `annotations` and `pod_annotations` arguments name
    their target on create and update: the object itself
    (`metadata.annotations`), or the pod template (`spec.template` or, for
    CronJobs, `spec.jobTemplate.spec.template`). The update tools'
    descriptions mention `annotations`.

## [0.8.0] - 2026-12-01

MCP protocol revision 2026-07-28 alongside 2025-11-25; Agent Skills over MCP
(the Skills extension engine in the library, and two bundled skills the
server serves); `get_pod_logs` `previous`; metrics over OpenTelemetry only,
now that the Prometheus metrics deprecated in v0.7.0 and `/metrics` are gone;
and a `service.instance.id` per replica.

**Upgrading:**
- **Server operators:**
  - **`/metrics` and the Prometheus metrics are gone.** Remove scrape jobs
    for `/metrics`. Export over OTLP (`OTEL_EXPORTER_OTLP_ENDPOINT`, Helm
    `otel.*`) to a Collector or to Prometheus's OTLP receiver, and move
    dashboards and alerts to `mcp_server_operation_duration_seconds_*`.
    [Removed Prometheus metrics](docs/src/telemetry.md#removed-prometheus-metrics)
    maps every old query.
  - **Exported telemetry carries `service.instance.id`,** which Prometheus
    makes the `instance` label: the pod name (`POD_NAME`, which the Helm
    chart and the Kustomize manifests now set), else `HOSTNAME`, else a
    random UUID chosen at startup. Replicas no longer overwrite each other's
    series. A value set in `OTEL_RESOURCE_ATTRIBUTES` (Helm
    `otel.resourceAttributes`) still wins, and the chart doesn't add
    `POD_NAME` if `extraEnv` or `otel.extraEnv` already set it.
  - **Protocol 2026-07-28 needs no configuration.** A request with
    `io.modelcontextprotocol/protocolVersion` in `params._meta` is served
    statelessly per 2026-07-28; `initialize` and 2025-11-25 clients are
    served exactly as before. Over HTTP, 2026-07-28 requests carry
    `MCP-Protocol-Version`, `Mcp-Method` and, for some methods, `Mcp-Name`
    headers that must match the body, so a proxy in front must pass them
    through. See [Protocol Support](docs/src/protocol.md).
  - **Skills:** 2026-07-28 clients see the Skills extension and the bundled
    `troubleshoot-workload` and `safe-rollout` skills; 2025-11-25 clients
    don't. Nothing to configure. See [Skills](docs/src/skills.md).
  - `get_pod_logs` takes `previous: true` for a container's previous
    instance. It reads the same `pods/log` subresource, so RBAC is unchanged.
  - `notifications/cancelled` is accepted and ignored on both revisions: no
    reply on stdio (it got a `-32601` error with a `null` id), `202` over
    HTTP.
- **Library users** (deckwatch): pin `tag = "v0.8.0"`. kube 5, k8s-openapi
  0.29 and the MSRV (1.95) are unchanged.
  - `cargo semver-checks` against v0.7.0 finds one API break, hence the
    minor release: `JsonRpcError` has a new public field, `data`, so a struct
    literal must set it (or use `JsonRpcError::new(code, message)`).
    deckwatch builds none.
  - `mcp::handle_tool` no longer records anything through the `metrics`
    facade. The same data is the `mcp.server.operation.duration` event that
    `tracing-opentelemetry`'s `MetricsLayer` turns into a histogram.
  - New, without the `server` feature: `mcp_k8s::skills` (`SkillRegistry`,
    `Skill::from_files`, `skills::lint`) to serve the bundled skills and your
    own, and helpers to serve both protocol revisions (`mcp::revision`,
    `mcp::streamable_http`, `mcp::extension`, the `JsonRpcError`
    constructors); see
    [For library users](docs/src/protocol.md#for-library-users). The crate's
    `build.rs` now runs in your build and embeds the repository's `skills/`.

### Breaking changes
- **The deprecated Prometheus metrics and the `/metrics` endpoint are
  removed.** `mcp_k8s_tool_calls_total{tool,status}`,
  `mcp_k8s_tool_call_duration_seconds{tool}` (recorded by the library's
  `mcp::handle_tool` through the `metrics` crate) and
  `mcp_requests_total{method}` (binary), deprecated in v0.7.0, are gone. They
  were all `/metrics` served, so the endpoint is gone too: it answers 404, or
  401 when `--auth-token` is set. The OpenTelemetry histogram
  `mcp.server.operation.duration`, exported over OTLP, carries the same
  data. The library no longer depends on `metrics`, and the binary no longer
  on `metrics-exporter-prometheus`. The Helm chart and the Kustomize
  manifests never scraped `/metrics`, so they're unchanged. (#49)
  **Upgrading:**
  - Server operators: remove scrape jobs for `/metrics`, export over OTLP
    (`OTEL_EXPORTER_OTLP_ENDPOINT`, Helm `otel.*`) to a Collector or to
    Prometheus's OTLP receiver, and move dashboards and alerts to
    `mcp_server_operation_duration_seconds_*`, as Prometheus names the
    histogram, with underscored labels. For example,
    `sum by (tool)(rate(mcp_k8s_tool_calls_total[5m]))` becomes
    `sum by (gen_ai_tool_name)(rate(mcp_server_operation_duration_seconds_count{mcp_method_name="tools/call"}[5m]))`,
    `status="error"` becomes `error_type!=""` and `status="denied"` becomes
    `mcp_k8s_decision="denied"`. The Telemetry docs page
    ([Removed Prometheus metrics](docs/src/telemetry.md#removed-prometheus-metrics))
    maps every old query, latency included, and lists what counts
    differently.
  - Library users (deckwatch): `handle_tool` no longer records anything
    through the `metrics` facade, so a `metrics` recorder gets nothing from
    mcp-k8s. The same data is the `mcp.server.operation.duration` event that
    `tracing-opentelemetry`'s `MetricsLayer` turns into a histogram. The
    public API is unchanged.
- **Library:** `JsonRpcError` has a `data` field (skipped when `None`), so
  code that builds it with a struct literal must set it; use
  `JsonRpcError::new(code, message)`. deckwatch doesn't build one. (#50)

### Known limitations
- Not implemented for 2026-07-28: `subscriptions/listen` (the server sends no
  list-changed or resource-update notifications, and doesn't advertise
  `listChanged` or `subscribe`), `Mcp-Param-*` headers (ignored: no tool
  marks a parameter with `x-mcp-header`) and server-initiated input requests
  (the server never asks the client for input).
- The 2026-07-28 support hasn't been run against the official MCP
  conformance suite.

### Added

- **Agent Skills: the Skills extension engine in the library**
  (`mcp_k8s::skills`), for the MCP Skills extension
  (`io.modelcontextprotocol/skills`).
  - `SkillRegistry` serves the skills bundled in the new top-level `skills/`
    directory (embedded at build time by `build.rs`) and any an embedder adds
    from in-memory files (`Skill::from_files`, `add`, `add_bundled`,
    `remove`), with or without a path prefix.
  - Skills are validated when built: frontmatter `name` and `description`, the
    name equal to the directory name, relative paths without `..`, text files
    only, at most 512 files and 16 MiB.
  - Manifests carry the SHA-256 digest and size of the exact bytes served, and
    the frontmatter is kept field for field.
  - Pure handlers for `skills/list` (cursor pagination), `skills/get`,
    `resources/read` of `skill://` URIs and `resources/directory/read`, with
    `-32602` errors, plus `declare_capability` for `server/discover` and
    `resources()` for `resources/list`.
  - `skills::lint`: the checks CI runs on the bundled skills (common host size
    limits, references, tool names that exist), for embedders' tests.
  - The library now depends on `sha2` (its dependencies were already in the
    graph) and uses `serde-saphyr`, already in the graph through kube.
  - The `mcp-k8s` server serves them to 2026-07-28 clients (see below).
    (#48)
- **Two bundled skills:** `troubleshoot-workload`, a read-only triage of a
  failing Deployment, StatefulSet, DaemonSet, Job or Pod (`CrashLoopBackOff`,
  `ImagePullBackOff`, `OOMKilled`, `Pending`, probe failures, failed Jobs),
  and `safe-rollout`, for changing an image or configuration with pre-flight
  checks, a watched rollout, verification and a rollback on failure. (#48)
- `get_pod_logs` takes `previous: true` to read the logs of a container's
  previous, terminated instance, for example in `CrashLoopBackOff`. (#48)
- **MCP protocol revision 2026-07-28, alongside 2025-11-25.** A request whose
  `params._meta` carries `io.modelcontextprotocol/protocolVersion` is served
  statelessly per 2026-07-28, on stdio and HTTP alike; `initialize` and every
  other request are served exactly as before. For 2026-07-28 requests:
  - `server/discover`: supported versions (`2026-07-28`, `2025-11-25`),
    capabilities (with an `extensions` object), the server instructions and
    `_meta.serverInfo`.
  - Every result has `resultType: "complete"` and the server's name and
    version under `_meta["io.modelcontextprotocol/serverInfo"]`.
  - `server/discover`, `tools/list`, `prompts/list`, `resources/list` and
    `resources/templates/list` carry `ttlMs: 300000` and `cacheScope:
    "public"`; `resources/read` carries `ttlMs: 0` and `cacheScope:
    "private"`.
  - The `k8s://` URI templates are listed by `resources/templates/list`
    (they aren't resources), and `resources/list` lists the skills'
    `SKILL.md` files.
  - Errors: resource not found is `-32602` with `data.uri`, other read
    failures `-32603` (never `-32000`); `HeaderMismatch` (`-32020`) and
    `UnsupportedProtocolVersion` (`-32022`, with `data.supported` and
    `data.requested`); a missing or malformed `_meta` field is `-32602`.
  - Streamable HTTP: the `MCP-Protocol-Version`, `Mcp-Method` and `Mcp-Name`
    headers must match the body (`400` otherwise), an unknown method is `404`,
    a notification is `202`, and no `Mcp-Session-Id` is issued or required.
  - `ping`, `logging/setLevel`, `resources/subscribe`,
    `resources/unsubscribe` and `initialize` are method not found.
    `subscriptions/listen` isn't implemented: the server emits no change
    notifications.
  - On stdio, a `server/discover` probe gets a discovery result, or `-32022`
    for a version the server doesn't speak.

  See [Protocol Support](docs/src/protocol.md). (#50)
- **Library helpers for embedders serving both revisions**, without the
  `server` feature: `mcp::revision` (version constants, the `_meta` keys,
  `classify_request`, `RequestMeta`, `complete_result`/`MethodResult`,
  `CacheHint`/`CacheScope`, `ServerCapabilities`, `DiscoverResult`,
  `Implementation`), `mcp::streamable_http` (the header names and checks,
  Base64 header values, `status_for_error`), `mcp::extension` (the
  `Extension` trait and `Extensions`, to declare MCP extensions and route
  their requests), `JsonRpcError` codes and constructors
  (`header_mismatch`, `missing_required_client_capability`,
  `unsupported_protocol_version`, `resource_not_found`, ...),
  `error_response_with`, `ClientInfo::from_meta` and
  `resources::generic::get_object_json` with `GetObjectError` (whether a
  lookup failed because the object doesn't exist). (#50)
- The binary's dispatch takes MCP extensions: each is declared under
  `capabilities.extensions` and offered every request the core methods don't
  serve and every `resources/read` of a non-`k8s://` URI. (#50)
- **The `mcp-k8s` server serves the bundled skills** (the Skills extension)
  to 2026-07-28 clients: `server/discover` declares
  `io.modelcontextprotocol/skills` (`directoryRead: true`), and
  `skills/list`, `skills/get`, `resources/read` of `skill://` URIs and
  `resources/directory/read` are served, with `ttlMs: 300000` and `public`.
  2025-11-25 clients don't see them. `SkillRegistry` implements
  `mcp::Extension`, and `skills::CacheScope` is now `mcp::revision::CacheScope`.
  (#50)

### Changed

- `notifications/cancelled` is accepted and ignored: no response on stdio
  (it used to get a `-32601` error with a `null` id), `202 Accepted` over
  HTTP. (#50)
- With `--cors-allowed-origins`, browser preflights may also send the
  `Mcp-Method` and `Mcp-Name` headers. (#50)
- Telemetry names the 2026-07-28 methods `server/discover` and
  `subscriptions/listen` and the Skills extension's `skills/list`,
  `skills/get` and `resources/directory/read` in span names and on the metric
  instead of `_OTHER`, and records `mcp.protocol.version` and the client name
  and version from a 2026-07-28 request's `_meta`. (#50)
- The container image and the pinned toolchain (`rust-toolchain.toml`) build
  with Rust 1.100 (was 1.99). The MSRV (`rust-version = "1.95"`) is unchanged.
  (#46)

### Fixed

- **Each replica's OpenTelemetry export has its own `service.instance.id`.**
  The binary set none, so replicas exporting metrics to the same Prometheus
  OTLP receiver produced the same series (the receiver makes the attribute
  the `instance` label) and overwrote each other's values. The binary now
  sets it on traces, metrics and logs to `POD_NAME`, else `HOSTNAME`, else a
  random UUID chosen at startup. A `service.instance.id` set in
  `OTEL_RESOURCE_ATTRIBUTES` (Helm `otel.resourceAttributes`) still wins. The
  Helm chart and the Kustomize manifests set `POD_NAME` from the downward
  API; the chart leaves it out when `extraEnv` or `otel.extraEnv` already
  set it, because a duplicate variable fails server-side apply. (#51)

### Internal

- `CLAUDE.md` lists the status checks the `main` ruleset requires (`check`,
  `msrv`, `deny (bans licenses sources)`, `docker-build` and `k3s`); it said
  there were none. `docs/COMPETITIVE_ANALYSIS.md` is marked as a July 2026
  snapshot, and its observability claims are corrected (OpenTelemetry over
  OTLP, no Prometheus endpoint). (#51)

## [0.7.0] - 2026-11-25

Security hardening: secret values opt-in and redacted everywhere, the
namespace allowlist enforced by every tool, HTTP browser and DNS-rebinding
protections, privileged CSR approvals refused, `exec_pod` limits, audit
events, MCP-conformant tool errors, and a hardened Helm chart.

**Upgrading** (see [Security](docs/src/security.md) for the full defaults):
- **Server operators:**
  - Secret values now need `--enable-secret-decode` (Helm
    `permissions.enableSecretDecode`).
  - Tool failures come back as `isError` results, not JSON-RPC errors.
  - `port_forward_check` counts as an update, and `get_resource_yaml` is
    gone.
  - `--namespaces` is now enforced on namespace objects, cluster-wide
    listings and `drain_node`.
  - Approving `system:` CSRs needs `--allow-privileged-csr`.
  - Set `--auth-token-file` and `--allowed-hosts` (Helm `http.*`); the
    server warns without them.
  - The Helm chart's ClusterRole is scoped to what the tools use. Add
    `rbac.extraRules` for anything else.
- **Library users** (deckwatch): `ActionPermissions::default()` now turns
  secret decoding off as well (`with_secret_decode(true)`). `cargo
  semver-checks` finds no library API break against 0.6.0; the breaking
  changes are behavioural (defaults, error format), which is why this is a
  minor release.

### Breaking changes
- **`port_forward_check` is an update action** (`pod-update`), like
  `exec_pod`: it opens a port-forward tunnel, which RBAC treats as `create`
  on `pods/portforward`. Read-only mode (and the Helm chart's
  `rbac.readOnly`) now removes it instead of letting it fail with 403.
- **The deprecated `get_resource_yaml` alias is removed.** Use
  `get_resource_json` (same arguments; it always returned JSON).
- **Tool errors are MCP tool results, not JSON-RPC errors.** A tool that ran
  and failed, or was refused (permissions, workload policy), now returns a
  successful JSON-RPC response with `isError: true` and the message in
  `content`, as the MCP spec requires, so the model sees why. It used to be a
  JSON-RPC error `-32000`. An unknown tool, or an unknown prompt in
  `prompts/get`, is now `-32602` (invalid params).
- **Secret values are opt-in.** `ActionPermissions::default()` now has
  `secret_decode_enabled: false` (`with_secret_decode(true)` enables it), and
  the server needs `--enable-secret-decode` (`ENABLE_SECRET_DECODE`).
  Without it `get_secret` refuses `decode: true` with an error naming the
  flag (it used to ignore it silently). `--disable-secret-decode` is
  deprecated but still honoured, and wins.

### Security
- **Namespace allowlist bypasses fixed.** With `--namespaces` (or a library
  allowlist) set:
  - `delete_namespace`, `update_namespace` and `create_namespace` acted on any
    namespace (e.g. `delete_namespace kube-system`); they now refuse
    namespaces outside the allowlist, like `get_namespace`.
  - `watch_resource` and `list_custom_resources` without a namespace, on a
    namespaced kind, and `list_csistoragecapacities` without a namespace,
    acted across **all** namespaces; they now refuse with `namespace is
    required`. Without an allowlist they behave as before.
  - `drain_node` deleted pods in every namespace on the node; it now refuses,
    before cordoning, when non-DaemonSet pods outside the allowlist would be
    evicted.
  - `create_rolebinding` fetched the bound Role from the target namespace
    before checking the allowlist (leaking whether it exists and its
    rules in the error); the check now comes first, and the bound-role lookup
    checks the allowlist itself.
  - `can_i` and `list_my_permissions` answered for any namespace; they now
    refuse namespaces outside the allowlist.
  - The custom resource tools ran API discovery before refusing a disallowed
    namespace; they now refuse before any request.
- New `tests/namespace_allowlist.rs` calls every tool that takes a namespace
  with one outside the allowlist and requires a refusal before any API
  request, and fails for a new tool without a namespace argument unless it
  is listed as exempt with a reason.
- **Secret values leaked through the generic tools.** `get_resource_json`,
  its `get_resource_yaml` alias and `k8s://<ns>/secrets/<name>` resources
  returned a Secret's base64 `data` even with secret decoding disabled. They
  now redact `data`, `stringData` and the
  `kubectl.kubernetes.io/last-applied-configuration` annotation unless
  decoding is enabled.
- `get_secret` redacts the `last-applied-configuration` annotation (the full
  applied manifest, values included, for Secrets created with
  `kubectl apply`) unless values are being returned.
- **`approve_csr` checks the identity a CSR requests** (breaking default for
  server operators and library users). It parses the PEM/PKCS#10
  `spec.request` and refuses to approve: group `system:masters` (a
  cluster-admin client certificate) for any signer; any other `system:` user
  (CN) or group (O), such as nodes, control-plane components, service
  accounts, `system:anonymous` and `system:unauthenticated`, including kubelet
  client certificates; and requests it can't parse. A node's request for its
  own serving certificate (`kubernetes.io/kubelet-serving`,
  `CN=system:node:<name>`, `O=system:nodes`, requested by that node) is still
  allowed. The rejection names the opt-in below, and the tool call is recorded
  as denied (`policy:allow_privileged_csr`). The approval patch carries the
  checked CSR's `resourceVersion`, so a CSR recreated under the same name in
  between isn't approved unchecked.
- **No CORS by default, and cross-site browser requests are refused.** The
  HTTP server used `CorsLayer::permissive()`, so any web page could call it
  from a visitor's browser. It now sends no CORS headers unless
  `--cors-allowed-origins` lists the origin, and a browser-initiated
  cross-site request that could change state (`Origin`/`Sec-Fetch-Site` from
  another site) gets 403. MCP clients and curl send neither header.
- **DNS-rebinding protection** (required by the MCP Streamable HTTP spec):
  `--allowed-hosts` (`MCP_K8S_ALLOWED_HOSTS`) refuses requests for other
  `Host` names with 403. On a loopback `--listen` it defaults to
  `localhost`, `127.0.0.1` and `[::1]`. Otherwise any host is accepted and a
  warning is logged. `/healthz` is exempt.
- **Request limits:** `--max-request-bytes` (default 4 MiB, 413) and
  `--request-timeout-secs` (default 360 s, 408).
- `--auth-token-file` (`AUTH_TOKEN_FILE`) reads the token from a file, so it
  stays out of `ps`. An empty token is a startup error. The server warns at
  startup when it serves HTTP without a token on a non-loopback address.
- kube 5.1.0 → 5.2.0 (RUSTSEC-2026-0600: kube-client's OpenSSL connector
  trusted the system certificate store in addition to the kubeconfig CA).
  mcp-k8s uses the rustls connector, so it wasn't affected, but the advisory
  was flagged on every build.

### Added
- Helm values for the HTTP protections and secret decoding:
  `http.auth.existingSecret`/`key` (mounted as a file, `AUTH_TOKEN_FILE`),
  `http.allowedHosts`, `http.corsAllowedOrigins` and
  `permissions.enableSecretDecode`.
- Docs: a [Security](docs/src/security.md) page (defaults table, deployment
  checklist) and [Releases and Compatibility](docs/src/releases.md) (release
  policy, pinning, the mcp-k8s ↔ kube ↔ Kubernetes ↔ deckwatch matrix).
- Namespace-allowlist refusals are recorded as telemetry denials
  (`mcp_k8s.denied_rule=namespace_allowlist`) and audited.
- Helm chart: `podSecurityContext` and `securityContext` values, defaulting to
  the Pod Security "restricted" profile (non-root 65534, read-only root
  filesystem, no privilege escalation, all capabilities dropped, seccomp
  `RuntimeDefault`). The Kustomize Deployment gets the same.
- Helm chart: `rbac.readOnly` (get/list/watch only, and the server's
  create/update/delete switches turned on so `tools/list` matches), the
  recommended starting point; `rbac.secrets` to leave Secrets out of the role;
  `rbac.csrSigners` for the signer `approve` permission `approve_csr` and
  `deny_csr` need; `rbac.extraRules` (for custom resources) and
  `rbac.allowWildcards`.
- Helm chart NetworkPolicy: egress restricted to the API server, DNS and the
  OTLP endpoint (`networkPolicy.egress.*`), and `networkPolicy.extraIngressFrom`.
- Kustomize `network-policy/` overlay.
- **Audit events:** every tool call that writes, deletes or execs, and every
  denied call, emits an `audit` event on the `tracing` target
  `mcp_k8s::audit` with the tool, action, decision and denied rule, outcome,
  target and argument keys. Argument values are never included. Route the
  target to its own sink for an audit trail.
- **`apply_manifest` takes a `namespace` argument** (deckwatch passes one; it
  used to be ignored). It fills `metadata.namespace` when the manifest has
  none, a mismatch with `metadata.namespace` is refused, and both are checked
  against the namespace allowlist. `create_custom_resource` gets the same
  filling. The workload policy still doesn't apply to `apply_manifest`.
- `K8sClient::has_namespace_allowlist()` and
  `K8sClient::namespace_required_error()`.
- `--allow-privileged-csr` / `MCP_K8S_ALLOW_PRIVILEGED_CSR` and
  `WorkloadPolicy.allow_privileged_csr` (on in `WorkloadPolicy::permissive()`)
  to approve such CSRs anyway. Library: `policy::check_csr`,
  `policy::parse_csr_identity` and `policy::CsrIdentity`.
- `get_csr` returns the parsed subject (`subject.common_names`,
  `subject.organizations`) and the requester's groups (`requestor_groups`).
- Dependencies: `x509-cert` 0.3 (RustCrypto, without its `pem` feature) and
  `pem` 4 (already used by kube-client) in the library.

### Changed
- The chart's RBAC rules, and the Kustomize ClusterRole, are scoped to what the
  tools use: write verbs only on resources that have write tools, read-only
  everywhere else (leases, endpointslices, events, endpoints, admission
  configuration, flow control, priority/runtime classes, CSI internals,
  metrics), the self-review APIs `create` only, and `nodes` `patch` and
  `persistentvolumes` `delete` instead of full CRUD. Rules were added for what
  tools used without a grant: `pods/exec`, `pods/portforward`,
  `pods/eviction`, `customresourcedefinitions` and the read-only DRA,
  IPAddress/ServiceCIDR, VolumeAttributesClass, LeaseCandidate,
  ClusterTrustBundle, MutatingAdmissionPolicy, StorageVersion and
  StorageVersionMigration APIs.
- `rbac.clusterWide: false` now creates a Role and RoleBinding in each
  namespace of `namespaces` (the release namespace when empty) and leaves out
  cluster-scoped resources; it used to create one Role in the release
  namespace only.
- The Kustomize manifests moved to `helm/charts/mcp-k8s/base/`
  (`kubectl apply -k helm/charts/mcp-k8s/` still works). The `read-only/`
  overlay now also narrows the ClusterRole to get/list/watch.
- When `networkPolicy.enabled`, egress is now restricted too (set
  `networkPolicy.egress.enabled: false` for the old ingress-only policy), and
  the ingress rule targets the container's `http` port instead of
  `service.port`.
- **`exec_pod` refuses pods with node-level access** (privileged containers,
  `hostNetwork`/`hostPID`/`hostIPC`, `hostPath` volumes, added capabilities,
  Unconfined profiles) unless the operator allows the setting with the
  matching `--allow-*` flag. The error names the flag(s). It reads the pod
  first, so it now needs `get` on pods as well as `create` on `pods/exec`.
- **`exec_pod` has a timeout and an output cap.** New `timeout_secs` argument
  (default 60, max 300): a command still running at the deadline returns the
  output so far with `timed_out: true` and the exec session is closed. Each of
  stdout and stderr is capped at 1 MiB with a truncation marker. stdout and
  stderr are now read concurrently, which also fixes a hang when a command
  wrote more than about 1 KiB to stderr before closing stdout.
- `port_forward_check` gives up after 10 seconds instead of waiting forever.
- `get_custom_resource`, `update_custom_resource` and `delete_custom_resource`
  require `namespace` for namespaced kinds (they used to address the
  cluster-scoped path and fail with a 404), and address cluster-scoped kinds
  without a namespace even if one is passed.

### Deprecated
- The Prometheus metrics `mcp_k8s_tool_calls_total`,
  `mcp_k8s_tool_call_duration_seconds` and `mcp_requests_total` are
  deprecated and will be removed in v0.8.0. Use the OpenTelemetry metric
  `mcp.server.operation.duration`. Their `# HELP` text says so.

### Fixed
- `kubectl apply -k helm/charts/mcp-k8s/read-only/` failed with a kustomize
  cycle error (the overlay sat inside its own base).
- The chart's NetworkPolicy rendered two `from:` keys when both
  `allowedCIDRs` and `allowedNamespaces` were set, dropping one of them.

### Internal
- CI `manifests` job: `helm lint --strict` with the recommended value
  combinations and `kubectl kustomize` for every overlay.
- The k3s tests pin their images by multi-arch index digest: the k3s image
  (`MCP_K8S_K3S_TAG` still overrides it) and the busybox and pause images k3s
  pulls for the workloads.
- The aws-lc-rs TLS provider (and its cmake build) is no longer compiled.
  ring was already the provider in use: `rustls` is built without default
  features and `axum-server` with `tls-rustls-no-provider`.


## [0.6.0] - 2026-11-24

Typed workload tools that cover the pod template, workload guardrails on every
typed write tool, and `apply_manifest` turned into an opt-in, unrestricted
escape hatch for users who know what they're applying.

**Upgrading.** This release changes defaults, not the library API (cargo
semver-checks finds no API break against 0.5.2), so it's a minor bump:
- **Server operators:** writes the guardrails reject now fail with an error
  naming the flag that allows them (`--allow-*`). `apply_manifest` is gone
  from `tools/list` unless you pass `--enable-apply-manifest`.
- **Library users** (deckwatch): `ActionPermissions::default()` now carries the
  restrictive `WorkloadPolicy` and has `apply_manifest_enabled: false`. Expose
  the policy and `with_apply_manifest(bool)` as settings before upgrading.

### Breaking changes
- **Workload guardrails, restrictive by default.** The typed create tools, the
  update tools, `create_custom_resource` and `update_custom_resource` now run
  a workload policy (`mcp_k8s::policy::WorkloadPolicy`, on
  `ActionPermissions`). `apply_manifest` doesn't (see below). By default the
  policy rejects:
  - privileged containers, `allowPrivilegeEscalation: true`, capabilities
    beyond the runtime's default set, `hostNetwork`/`hostPID`/`hostIPC`,
    `hostPath`, `hostPort`, volume types outside the safe set (nfs, inline csi,
    gitRepo, …), and Unconfined seccomp/AppArmor;
  - NodePort, LoadBalancer and ExternalName Services, and `externalIPs`;
  - ingress `*-snippet` annotations and nginx config injection in ingress-nginx
    annotation values (IngressNightmare);
  - RBAC escalation: escalate/bind/impersonate, wildcards, aggregation, binding
    cluster-admin or a role with such rules, anonymous subjects, and
    service-account token Secrets;
  - pod-security namespace labels set to `privileged`.

  Each rule has an opt-in flag (`--allow-*`, `MCP_K8S_ALLOW_*`, or a
  `WorkloadPolicy` field), and every rejection names it. Library users who
  pass `ActionPermissions::default()` (deckwatch does) get the restrictive
  policy; `ActionPermissions::default().with_workload_policy(WorkloadPolicy::permissive())`
  restores the old behaviour.
- **`apply_manifest` is off by default.** It's hidden from `tools/list` and
  refused until the operator passes `--enable-apply-manifest`
  (`ENABLE_APPLY_MANIFEST`; Helm `permissions.enableApplyManifest`; library
  `ActionPermissions::with_apply_manifest(true)`). `ActionPermissions::default()`
  now has `apply_manifest_enabled: false`. Enabled, it's still a raw
  server-side apply **without the workload policy**: for users who know exactly
  what they're applying. It's marked `destructiveHint: true`, so MCP clients
  ask the user before each call, and its description and the server
  instructions tell agents to use it only on the user's explicit request,
  after showing them the manifest, and never to get around a rejection.
  `--disable-apply-manifest` is deprecated but still honoured, and wins.
- **`apply_manifest` honours the per-resource switches.** It looks the object
  up and needs `<resource>-create` or, for an existing object,
  `<resource>-update`. `--disable-update` used to be bypassable through it.
  The namespace allowlist still applies too.
- **Custom resource writes need an allowlisted API group**
  (`--allow-custom-resource-groups`), because operators can turn custom
  resources into pods or RBAC objects. This covers `create_custom_resource`,
  `update_custom_resource`. Reads are unaffected. The custom resource tools
  also refuse built-in kinds; use the typed tools.
- **Secure defaults in the typed create tools.** When the caller doesn't set
  them, pods get `runAsNonRoot: true`, seccomp `RuntimeDefault`,
  `allowPrivilegeEscalation: false`, `capabilities.drop: [ALL]` (non-root
  containers) and `automountServiceAccountToken: false` (unless
  `service_account_name` is set). Images that must run as root need
  `security_context: {"run_as_non_root": false}`; `--no-secure-defaults` turns
  the defaults off.
- **`exec_pod` is an update action** (`pod-update`). It used to fall through to
  "read", so read-only mode couldn't turn it off.
- **Typed workload, Service and Ingress tools reject unknown arguments**,
  listing the valid ones; they used to ignore them. camelCase spellings of the
  documented arguments are accepted.
- **Update tools check their result.** `update_deployment` (and its labels,
  annotations and affinity variants, `rollback_deployment`),
  `update_statefulset`, `update_daemonset`, `update_cronjob`, `update_service`,
  `update_ingress`, `update_namespace` and `update_custom_resource` send the
  patch as a server-side dry run first and refuse a result that breaks the
  policy. This includes modifying a workload that already breaks it. Each
  update makes up to three API calls.

### Added
- **Shared pod template arguments** for `create_pod`, `create_job`,
  `create_cronjob`, `create_deployment`, `create_statefulset`,
  `create_daemonset` and their update tools:
  - **containers:** multiple containers; init containers and native sidecars;
    env from values, secrets, configmaps, fields and resources; `env_from`
    with prefix; args; ports; resources including ephemeral-storage; volume
    mounts; liveness/readiness/startup probes (httpGet, tcpSocket, exec, grpc);
    lifecycle hooks; working dir; image pull policy; container securityContext;
  - **pod:** volumes (configMap, secret, emptyDir with medium/sizeLimit, PVC,
    projected incl. service account tokens, downwardAPI; hostPath/nfs/csi
    gated); service account and token automounting; image pull secrets;
    node selector; tolerations; affinity; topology spread; priority class;
    termination grace period; DNS policy/config; host aliases; runtime class;
    hostname/subdomain; process namespace sharing; service links; pod
    securityContext; labels; annotations; pod annotations; custom selectors.

  See `docs/src/tools/pod-template.md`.
- Job settings: `ttl_seconds_after_finished`, `active_deadline_seconds`,
  `completions`, `parallelism`, `completion_mode`, `backoff_limit_per_index`,
  `max_failed_indexes`, `pod_failure_policy`, `success_policy`,
  `pod_replacement_policy`, `suspend`.
- CronJob settings: `time_zone`, `concurrency_policy`, `suspend`,
  `starting_deadline_seconds`, history limits, and all Job settings.
  `update_cronjob` takes all of them plus the pod template.
- Deployment `strategy`, `min_ready_seconds`, `revision_history_limit`,
  `progress_deadline_seconds`.
- StatefulSet `volume_claim_templates`, `pod_management_policy`,
  `update_strategy`, `persistent_volume_claim_retention_policy`.
- DaemonSet `update_strategy`.
- **`create_job_from_cronjob`** (tool #211): run a CronJob now, like
  `kubectl create job --from=cronjob/NAME`.
- **`create_service`**: several named ports (targetPort by number or name),
  headless services, session affinity, traffic policies, traffic
  distribution, IP families, `publish_not_ready_addresses`, labels and
  annotations; NodePort/LoadBalancer/ExternalName behind flags.
  **`update_service`** takes the mutable ones.
- **`create_ingress`** and **`update_ingress`**: several rules, path types,
  backends by port name, TLS, default backend, labels; the single-rule
  arguments still work.
- RBAC rules accept `resource_names`; ClusterRole rules accept
  `non_resource_urls`.
- `create_configmap`: `binary_data`, `immutable`, `labels`, `annotations`
  (`data` is no longer required when `binary_data` is given).
- `create_secret`: base64 `data`, `immutable`, `labels`, `annotations`
  (`string_data` is no longer required when `data` is given).
- `create_pvc`: `volume_mode`, `data_source` (restore a VolumeSnapshot or
  clone a PVC), `selector`, `volume_name`, `labels`, `annotations`.
- `create_hpa`/`update_hpa`: `target_memory_utilization`, any autoscaling/v2
  `metrics`, and `behavior`; `update_hpa` also takes
  `target_cpu_utilization`. `create_hpa` takes `labels` and `annotations`.
- `create_pdb`/`update_pdb`: `unhealthy_pod_eviction_policy`; `create_pdb`
  takes `labels` and `annotations`.
- `create_serviceaccount`: `image_pull_secrets`, `labels`.
- `create_role`, `create_clusterrole`, `create_rolebinding`,
  `create_clusterrolebinding`, `create_networkpolicy`: `labels`, `annotations`.
- MCP `instructions` in the `initialize` response, steering agents to the typed
  tools (`mcp_k8s::mcp::SERVER_INSTRUCTIONS` for library users).
- Helm chart: `permissions.enableApplyManifest` and `extraEnv` (to set the
  `MCP_K8S_ALLOW_*` guardrail variables). `permissions.disableApplyManifest`
  is deprecated.
- `ActionPermissions::with_apply_manifest(bool)`.
- Docs: `docs/src/tools/coverage.md` (typed tool coverage matrix),
  `docs/src/tools/pod-template.md`, and a guardrails section in
  `docs/src/permissions.md`.

### Changed
- Every `create_*`/`update_*` tool description says it is preferred over
  `apply_manifest`. `get_resource_json` no longer suggests passing its output
  back to `apply_manifest`.
- `apply_manifest` adds `app.kubernetes.io/managed-by: mcp-k8s` when the
  manifest has no managed-by label. The typed tools now also label pod
  templates with it.
- `create_service`, `create_ingress` and `update_ingress` moved from
  `mcp/handlers.rs` into the `service` and `ingress` resource modules. Their
  names and original arguments are unchanged.

### Fixed
- `update_deployment_affinity` sent `required_node_affinity` terms with
  snake_case keys (`match_expressions`), which the API server dropped, so
  required node affinity was silently not applied.
- `update_deployment`, `update_statefulset`, `update_daemonset` and
  `update_cronjob` patched a container named after the workload even when it
  didn't exist, which added a broken container. They now target the only
  container, or the one named in `container`.
- Numeric and boolean values in the `env` object became empty strings.
- Unknown probe types produced a probe without a handler, which the API
  server rejects. `grpc` probes are now supported.
- Per-resource switches now reach sub-tools: `--disable deployment-update`
  also disables `update_deployment_labels`, `update_deployment_annotations` and
  `update_deployment_affinity`, and `job-create` covers
  `create_job_from_cronjob`.
- `create_ingress` created backing Services even with `service-create`
  disabled.

## [0.5.2] - 2026-11-24

### Added
- **Native OpenTelemetry telemetry.** Every MCP request produces one SERVER
  span named `{mcp.method.name} {target}` (e.g. `tools/call apply_manifest`),
  one observation of the `mcp.server.operation.duration` histogram (seconds),
  and one log line, named after the OpenTelemetry GenAI MCP conventions
  (Development status, implemented against `semantic-conventions-genai`
  commit `7cb940f`). Tool calls record the tool, `mcp_k8s.action`
  (`read`/`write`/`delete`/`exec`), `mcp_k8s.decision` and
  `mcp_k8s.denied_rule`, `error.type` (`tool_error`, `permission_denied`,
  `unknown_tool`, `cancelled`, or the JSON-RPC code), the target namespace,
  kind, name and API version, and the argument keys. The metric carries only
  low-cardinality attributes. See the Telemetry docs page.
- **Library: `mcp_k8s::telemetry`**, `tracing` only (no `opentelemetry`
  dependency, so embedders on any OTel version get the data):
  - `server_span()`, the request span with every attribute declared;
  - `ToolCall` / `instrument_tool_call()` for an embedder's own tools,
    `record_denial()`, `finish_operation()`, `record_rpc_status()`;
  - `summarize()`, which classifies a call and redacts its arguments to keys
    plus the `ALLOWED_ARGUMENTS` scalars (namespace, name, kind, api_version,
    group, version, replicas, image, container, pod_name, job_name, cluster,
    decode);
  - `semconv`, every attribute and metric name; `ClientInfo`,
    `W3cTraceContext`, `is_known_tool()`.

  `mcp::handle_tool` now instruments every call it serves. Inside an
  embedder's running `ToolCall` it reports into that call instead, so one
  call never yields two spans. A canary test fills every string argument of
  every tool schema with a marker and fails if one outside the allowlist
  reaches telemetry.
- `ActionPermissions::denied_by(tool)` and `action_denied_by(resource,
  action)` name the setting that denies a call (`global:create`,
  `override:deployment-delete`, `apply_manifest:disabled`), for
  `mcp_k8s.denied_rule`. Guardrails report `policy:<setting>` through
  `telemetry::record_denial`.
- **Binary: OTLP export** of traces, the metric and logs over http/protobuf
  (new `otel` feature, enabled by `server`), configured by the standard
  `OTEL_*` variables (`OTEL_EXPORTER_OTLP_ENDPOINT` and per-signal endpoints,
  `_PROTOCOL`, `_HEADERS`, `_TIMEOUT`, `OTEL_SERVICE_NAME` defaulting to
  `mcp-k8s`, `OTEL_RESOURCE_ATTRIBUTES`, `OTEL_TRACES_SAMPLER`,
  `OTEL_*_EXPORTER=none`, `OTEL_SDK_DISABLED`) and off unless an endpoint is
  set. `MCP_K8S_OTEL_FILTER` (default `info`) filters exported spans and logs.
  gRPC isn't supported. TLS uses rustls with the ring provider the binary
  already installs.
- W3C trace context from `params._meta.traceparent`/`tracestate` (preferred)
  and the HTTP `traceparent` header (fallback, or a span link when both are
  present) becomes the request span's parent.
- `initialize` records the client's self-reported `clientInfo` name and
  version and the protocol version. On stdio they're attached to every later
  request; over HTTP, where mcp-k8s issues no `Mcp-Session-Id`, only to the
  `initialize` span.
- Helm: `otel.*` values (`endpoint`, `serviceName`, `clusterName`,
  `resourceAttributes`, `sampler`, `samplerArg`, per-signal switches,
  `headersSecret`, `filter`, `extraEnv`).

### Changed
- **Image tags:** pushes to `main` publish `:main` and `:<sha>` and no longer
  move `:latest`. Releases publish `:vX.Y.Z`, `:vX.Y` and `:latest`, so
  `:latest` is always the newest release. If you followed `main` through
  `:latest`, switch to `:main`.
- GitHub Release notes now carry the version's CHANGELOG section, plus a
  Cargo snippet for pinning the tag. They no longer have a raw commit log or
  the broken tool count.
- **Log output.** Every request ends with an `INFO` line, `tool call
  finished` or `request finished` (outcome, `duration_ms`, decision, target),
  on target `mcp_k8s::telemetry`; `processing request` moved to `DEBUG`. The
  request span is still `mcp_request`, but its fields changed: `method` is now
  `mcp.method.name`, and the random-UUID `trace_id` is now
  `mcp_k8s.request_id`. `trace_id` holds the W3C trace id when traces are
  exported. Embedders get the new `mcp_k8s::telemetry` events too: filter the
  target `mcp_k8s::telemetry::metrics` (metric observations) out of console
  logs.
- The server shuts down gracefully on SIGTERM/SIGINT: HTTP(S) stops
  accepting, finishes in-flight requests and exits; stdio exits. Telemetry is
  flushed first.
- `RUST_LOG` now filters console logs only.

- The crate declares `rust-version = "1.95"` (the MSRV, kube 5's minimum).
  Builds from a checkout use the toolchain in `rust-toolchain.toml` (1.99,
  the same as the release image).

### Fixed
- In stdio mode, logs went to stdout and mixed with the JSON-RPC stream. They
  go to stderr now; HTTP mode still logs to stdout.
- The Helm chart defaulted `image.tag` to `latest`, which every push to `main`
  overwrote, so installing a chart release ran an unreleased `main` build.
  `image.tag` now defaults to `v<appVersion>`, the image released with the
  chart.

### Internal
- `release.yaml` publishes only after CI passed on the tagged commit (new
  `ci-passed` job).
- CI hardening:
  - `rust-toolchain.toml` pins the toolchain, and CI fails if the Dockerfile's
    `rust:` tag drifts from it;
  - a new `msrv` job checks the library build on 1.95;
  - the release image is now built on every PR (`docker-build`, not pushed);
  - superseded PR runs are cancelled;
  - jobs default to `contents: read`;
  - Cargo commands use `--locked` and the dev profile has no debug info;
  - the rust cache is saved only from `main`;
  - every action is pinned to a commit SHA;
  - `docs.yaml` installs a pinned, checksum-verified mdBook (v0.5.4) instead of
    resolving "latest" through the GitHub API.
- Dependabot groups the OpenTelemetry crates (`otel-stack`), which have to
  move together.
- New dependencies, all behind `server` (via the new `otel` feature):
  `opentelemetry`, `opentelemetry_sdk`, `opentelemetry-otlp`,
  `opentelemetry-appender-tracing` (0.33), `tracing-opentelemetry` (0.34) and
  `reqwest` 0.13 (`blocking`, `rustls-no-provider`). The library-only build
  (`--no-default-features`) has no new dependencies.
- CI runs the k3s integration tests on every PR (`k3s` job), and
  `cargo semver-checks` of the library API against the last release (`semver`
  job, warn-only).
- The k3s tests wait for the API server to serve the `default` namespace and
  ServiceAccount before running, which fixes intermittent failures under load.
- The `cluster.rs` unit tests use a mock client and no longer need a
  kubeconfig, so `cargo test -- --ignored` can't reach a real cluster.

### Deprecated (announced)
- The Prometheus metrics `mcp_k8s_tool_calls_total`,
  `mcp_k8s_tool_call_duration_seconds` and `mcp_requests_total` are
  unchanged in this release. A later release will deprecate them in favour
  of the OpenTelemetry metric `mcp.server.operation.duration`, and the one
  after that will remove them.

## [0.5.1] - 2026-11-24

Security and dependency release. No library API changes.

### Security
- Lockfile updates for RustSec advisories: `h2` 0.4.21 (RUSTSEC-2026-0258),
  `rustls` 0.23.46 (RUSTSEC-2026-0285, -0346, -0348, -0349),
  `rustls-webpki` 0.103.17 (RUSTSEC-2026-0382), `webpki-root-certs` 1.0.12
  (RUSTSEC-2026-0383), `tokio` 1.54.1 (RUSTSEC-2026-0386, unsound),
  `url` 2.5.9 (RUSTSEC-2026-0592), and yanked `chacha20` 0.10.1 → 0.10.2.
- `utoipa` 5 → 6 and `utoipa-swagger-ui` 9 → 10 (server feature only). This
  replaces the build-time `zip` 3.0.0 dependency, which had six advisories
  (RUSTSEC-2026-0367, -0368, -0369, -0429, -0545, -0548), with `zip` 9. No API
  changes were needed.

### Changed
- Dependency updates from Dependabot: `tower-http` 0.6 → 0.7 and
  `axum-server` 0.7 → 0.9 (#21), `metrics-exporter-prometheus` 0.17 → 0.18
  (#22), and minor/patch bumps of `serde_json`, `thiserror`, `http`,
  `futures`, `clap`, `uuid` and `tokio-test` (#20). All of these are
  server-feature or dev dependencies except `serde_json`, `thiserror`, `http`
  and `futures`.
- The container image builds with `rust:1.99` (was 1.95). (#19)

### Internal
- Dependabot for cargo, Docker base images and GitHub Actions, plus Dependabot
  alerts and security updates.
- CI runs `cargo deny` (`deny` job): bans, licenses and sources block, and
  advisories only warn. `audit.yaml` runs the advisory check weekly and fails
  on findings. `deny.toml` now denies yanked crates, wildcard versions and
  unknown registries and git sources, and allows `CDLA-Permissive-2.0`
  (Mozilla CA data in `webpki-root-certs`). (#18, #23)
- Router tests for `/openapi.json` and the Swagger UI. (#18)

## [0.5.0] - 2026-11-24

kube 5 / k8s-openapi 0.29. Requires Kubernetes 1.33 or newer.

### Breaking changes
- **kube 5 and k8s-openapi 0.29 types in the public API.** `K8sClient::new`
  takes a kube 5 `kube::Client`, `K8sClient::inner()` returns one, and
  `Error::Kube` wraps a kube 5 `kube::Error`. Consumers must move to `kube` 5
  and `k8s-openapi` 0.29 together with this release.
- **Kubernetes 1.33 or newer.** k8s-openapi 0.29 supports Kubernetes 1.33–1.37.
  The `mcp-k8s` binary compiles against the oldest, `v1_33`. The Helm chart
  declares `kubeVersion: ">=1.33.0-0"`.
- **The library no longer enables a k8s-openapi version feature.** It used to
  hard-enable `v1_32`. k8s-openapi allows only one `v1_*` feature per build, so
  now the final binary chooses:
  - the `mcp-k8s` binary, through the default `server` feature
    (`k8s-openapi/v1_33`);
  - library consumers (`default-features = false`), in their own `Cargo.toml`,
    e.g. `k8s-openapi = { version = "0.29", features = ["v1_33"] }`.

  The library compiles with `v1_33` and `v1_34`, but not yet with `v1_35` or
  newer (StorageVersionMigration `v1alpha1` is gone there).
- **Rust 1.95 or newer**, kube 5's minimum. The Docker build uses `rust:1.95`.
- **Tools that moved to another API version.** Tool names, parameters and
  output fields are unchanged.
  - `list_ipaddresses`, `get_ipaddress`, `list_servicecidrs`,
    `get_servicecidr`: `networking.k8s.io/v1beta1` → `networking.k8s.io/v1`
    (GA since Kubernetes 1.33 and served by default).
  - `list_clustertrustbundles`, `get_clustertrustbundle`:
    `certificates.k8s.io/v1alpha1` → `certificates.k8s.io/v1beta1`.
  - `list_leasecandidates`, `get_leasecandidate`:
    `coordination.k8s.io/v1alpha2` → `coordination.k8s.io/v1beta1`.
  - `list_resourceclaims`, `get_resourceclaim`, `list_resourceclaimtemplates`,
    `list_resourceslices`, `list_deviceclasses`, `get_deviceclass`:
    `resource.k8s.io/v1beta1` → `resource.k8s.io/v1beta2`. The `spec` that
    `get_resourceclaim` returns has the v1beta2 shape: a request's device class
    is under `exactly`, or under the `firstAvailable` alternatives.
    `device_class_name` reads both.

  These stay on their API version, the newest in k8s-openapi `v1_33`:
  MutatingAdmissionPolicy and MutatingAdmissionPolicyBinding
  (`admissionregistration.k8s.io/v1alpha1`), StorageVersion
  (`internal.apiserver.k8s.io/v1alpha1`), StorageVersionMigration
  (`storagemigration.k8s.io/v1alpha1`) and VolumeAttributesClass
  (`storage.k8s.io/v1beta1`). No tools were removed or renamed.

### Known limitations
- Clusters serve alpha APIs, and beta APIs added since Kubernetes 1.24, only
  when they are enabled with `--runtime-config`. A default Kubernetes 1.35
  cluster serves only the GA versions. There the alpha/beta tools above return
  the API server's 404, including the DRA tools (GA `resource.k8s.io/v1`
  since 1.34) and the VolumeAttributesClass tools (GA `storage.k8s.io/v1`
  since 1.34). Using the GA versions needs a `v1_34` floor.
- StorageVersionMigration `v1alpha1` was removed in Kubernetes 1.35 (replaced by
  `v1beta1`). `list_storageversionmigrations` and `get_storageversionmigration`
  only work on 1.33 and 1.34 clusters with the alpha API enabled.

### Changed
- `kube` 4 → 5.1, `k8s-openapi` 0.28 → 0.29.

### Internal
- CI checks that the library's own k8s-openapi dependency enables no version
  feature, lints the library-only build with `--features k8s-openapi/v1_33`,
  and also runs the tests with `--no-default-features`. `make check` runs the
  library-only steps too (`clippy-lib`, `test-lib`).
- The k3s integration tests run against `rancher/k3s:v1.35.10-k3s1` instead of
  testcontainers' default v1.28 (override with `MCP_K8S_K3S_TAG`). New tests
  check the minimum server version and the `networking.k8s.io/v1` tools, and
  run every `list_*` tool against the server: it must decode the response, or
  get a 404 for an API the server doesn't serve.

## [0.4.0] - 2026-11-24

### Added
- **`get_resource_json`**, the honest name for the generic "get any resource"
  tool: it returns the full object as JSON. Edit the output and pass it back to
  `apply_manifest`, or convert it to YAML client-side if a person needs YAML.
- **`server` feature** (on by default). The standalone HTTP server's
  dependencies (`axum`, `axum-server`, `clap`, `tower-http`,
  `tracing-subscriber`, the Prometheus exporter, `utoipa`,
  `utoipa-swagger-ui`, `uuid`, `subtle`, `rustls`) are now optional, and the
  `mcp-k8s` binary requires the feature. Library users can depend with
  `default-features = false` to skip them. In particular this skips
  `utoipa-swagger-ui`'s build-time `zip` dependency and its security
  advisories. (#12)
- `readiness`, `liveness` and `startup` probe support in `update_deployment`. (#11)
- `envFrom` support in `create_deployment` and `update_deployment`. (#10)
- `update_deployment_labels`, `update_deployment_annotations` and
  `update_deployment_affinity` tools. (#9)

### Deprecated
- **`get_resource_yaml`** is now an alias for `get_resource_json`, with the
  same arguments and output. Despite its name it always returned JSON. It will
  be removed in the next minor release.

### Changed
- **`apply_manifest` is described as a last resort.** Its description now
  steers agents to the typed `create_*`/`update_*` tools, which validate input
  and enforce mcp-k8s's guardrails, whereas `apply_manifest` sends raw objects.
  It also states correctly that only **JSON** manifests are accepted. It
  previously claimed "YAML or JSON", but the parser has always rejected YAML.
  The documentation's YAML examples, which could never have worked, are now
  JSON.
- The documented tool count is corrected to 210, including the alias. It said
  202 while the code already had 209.
- Tool-call metrics are recorded inside the library's `handle_tool()`, so
  library consumers get `mcp_k8s_tool_calls_total` and friends without
  wrapping every call. (#7)
- The crate and Helm chart versions now match the release tag. Both said
  `0.1.0` through v0.3.1.

### Internal
- Metrics tests and rustfmt fixes. (#8)
- CI lints the library-only build (`cargo clippy --lib --no-default-features`). (#12)
- The release workflow verifies that the tag matches `Cargo.toml`,
  `Chart.yaml` and this changelog before publishing.

### Fixed
- Docs listed the old metric names (`mcp_tool_calls_total`,
  `mcp_tool_call_errors_total`). The tool metrics are
  `mcp_k8s_tool_calls_total{tool,status}` and
  `mcp_k8s_tool_call_duration_seconds{tool}`. The documented tool
  count was also stale (202). (#15)

## [0.3.1] - 2026-08-05

See the [GitHub release](https://github.com/alexconrey/mcp-k8s/releases/tag/v0.3.1).

## [0.3.0] - 2026-07-30

See the [GitHub release](https://github.com/alexconrey/mcp-k8s/releases/tag/v0.3.0).

## [0.2.0] - 2026-07-25

See the [GitHub release](https://github.com/alexconrey/mcp-k8s/releases/tag/v0.2.0).

[Unreleased]: https://github.com/alexconrey/mcp-k8s/compare/v0.5.0...HEAD
[0.5.0]: https://github.com/alexconrey/mcp-k8s/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/alexconrey/mcp-k8s/compare/v0.3.1...v0.4.0
[0.3.1]: https://github.com/alexconrey/mcp-k8s/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/alexconrey/mcp-k8s/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/alexconrey/mcp-k8s/releases/tag/v0.2.0
