# Protocol Support

mcp-k8s speaks two MCP protocol revisions side by side, on stdio and on
Streamable HTTP (`POST /mcp`, and `POST /mcp/sse`, which follows the same
rules):

| Revision | How a client uses it | State |
|---|---|---|
| [2026-07-28](https://modelcontextprotocol.io/specification/2026-07-28) | Every request carries its protocol version, client capabilities and client info in `params._meta`. No handshake. | None: each request stands alone |
| [2025-11-25](https://modelcontextprotocol.io/specification/2025-11-25) | An `initialize` handshake first. | The stdio process remembers the client from `initialize` (for telemetry); HTTP has no sessions |

Clients don't configure anything: the server decides per request.

## Which revision serves a request

1. A request whose `params._meta` has `io.modelcontextprotocol/protocolVersion`
   is a 2026-07-28 request.
2. `initialize` is always the 2025-11-25 handshake, unless it carries a valid
   2026-07-28 `_meta` (then it's a 2026-07-28 request for a method that
   doesn't exist: method not found).
3. Everything else is a 2025-11-25 request, served exactly as before
   2026-07-28 support existed.

A process can serve both at once: a 2026-07-28 request on a stdio process
that a 2025-11-25 client initialized is served statelessly and doesn't touch
the session.

## 2026-07-28

| Method | Result | Caching hints |
|---|---|---|
| `server/discover` | `supportedVersions` (`2026-07-28`, `2025-11-25`), `capabilities` (`tools`, `resources`, `prompts`, and `extensions` with `io.modelcontextprotocol/skills: {"directoryRead": true}`), `instructions` (the same text as `initialize`) | `ttlMs: 300000`, `public` |
| `tools/list` | Every enabled tool, in a fixed order | `ttlMs: 300000`, `public` |
| `tools/call` | As on 2025-11-25: tool failures and refusals are `isError` results | none (not cacheable) |
| `resources/list` | The bundled skills' `SKILL.md` files (`skill://<name>/SKILL.md`) | `ttlMs: 300000`, `public` |
| `resources/templates/list` | The twelve `k8s://` URI templates (`k8s://{namespace}/pods/{name}`, ...): they're templates, not resources | `ttlMs: 300000`, `public` |
| `resources/read` | `k8s://` URIs: the object as JSON, Secret values redacted unless decoding is enabled. `skill://` URIs: the skill file | `k8s://`: `ttlMs: 0`, `private`; `skill://`: `ttlMs: 300000`, `public` |
| `prompts/list`, `prompts/get` | The diagnostic prompts | `prompts/list`: `ttlMs: 300000`, `public` |
| `skills/list`, `skills/get`, `resources/directory/read` | The [Skills](./skills.md) extension: the bundled skills' entries (frontmatter and SHA-256 manifests) and their directories | `ttlMs: 300000`, `public` |

Every result has `resultType: "complete"` and the server's name and version
under `_meta["io.modelcontextprotocol/serverInfo"]`. The lists, the skills
and the discovery result only change when the server restarts with other
settings or another version, and they're the same for every caller, hence
`public`. Kubernetes objects change all the time and may hold Secret data,
hence `ttlMs: 0` and `private`.

Not in this revision, so method not found (`-32601`, HTTP `404`):
`initialize`, `ping`, `logging/setLevel`, `resources/subscribe` and
`resources/unsubscribe`. `subscriptions/listen` isn't implemented either: the
server sends no list-changed or resource-update notifications, and its
capabilities don't advertise `listChanged` or `subscribe`. The server never
logs to the client (`notifications/message`), whatever
`io.modelcontextprotocol/logLevel` asks for.

### Errors

| Situation | Code | HTTP status |
|---|---|---|
| `_meta` missing `io.modelcontextprotocol/clientCapabilities`, or malformed | `-32602` | `400` |
| An `MCP-Protocol-Version` header naming 2026-07-28 on a request without `_meta` (or `server/discover` without `_meta`) | `-32602` | `400` |
| A protocol version the server doesn't serve this way, including `2025-11-25` (reached through `initialize`) | `-32022` `UnsupportedProtocolVersion`, `data: {"supported": ["2026-07-28", "2025-11-25"], "requested": ...}` | `400` |
| A missing, malformed or disagreeing `MCP-Protocol-Version`, `Mcp-Method` or `Mcp-Name` header | `-32020` `HeaderMismatch` | `400` |
| Unknown method | `-32601` | `404` |
| Unknown tool or prompt | `-32602` | `200` |
| `resources/read` of a URI that names no resource: unknown scheme, unknown type, missing object or skill file | `-32602`, `message: "Resource not found"` or the reason, `data: {"uri": ...}` | `200` |
| `skills/get` of an unknown skill, a bad `skills/list` cursor, `resources/directory/read` of a file | `-32602` (`data: {"uri": ...}` when the request named one) | `200` |
| `resources/read` outside the namespace allowlist | `-32602`, `data: {"uri": ...}` | `200` |
| `resources/read` that fails in the API server, or no active cluster | `-32603` | `200` |

The server never requires a client capability, so it never sends
`MissingRequiredClientCapability` (`-32021`).

### Streamable HTTP

- Every 2026-07-28 request must carry `MCP-Protocol-Version` (equal to its
  `_meta` version) and `Mcp-Method` (equal to `method`). `tools/call`,
  `prompts/get` and `resources/read` also carry `Mcp-Name` (`params.name`, or
  `params.uri` for `resources/read`), plain or Base64-encoded
  (`=?base64?...?=`). Header names are case-insensitive, values aren't, and
  surrounding whitespace is ignored. A header sent twice is rejected.
- The server never issues `Mcp-Session-Id` and ignores one a client sends.
  `GET` and `DELETE` on `/mcp` get `405 Method Not Allowed`: there is no
  standalone stream.
- A notification carrying 2026-07-28 `_meta`, or sent with a 2026-07-28
  `MCP-Protocol-Version` header, gets `202 Accepted` with no body.
- `Mcp-Param-*` headers are ignored: no tool marks parameters with
  `x-mcp-header`.
- With `--cors-allowed-origins`, browser preflights may send
  `MCP-Protocol-Version`, `Mcp-Method` and `Mcp-Name`.

### stdio

A client that supports both revisions should probe with `server/discover`
before anything else. mcp-k8s answers with a discovery result, or with
`-32022` listing the supported versions when the probe asks for a version it
doesn't speak, so the client retries instead of falling back to `initialize`.
Clients that only speak 2025-11-25 send `initialize` as before.

`notifications/cancelled` is accepted and ignored on both revisions (no
response on stdio, `202` over HTTP): the server handles one stdio request at
a time, so a cancellation always arrives after the response, and over HTTP
closing the stream is the cancellation. Other 2026-07-28 notifications get
no response either.

## 2025-11-25

Unchanged: `initialize`, `notifications/initialized`, `ping`, `tools/list`,
`tools/call`, `resources/list` (which lists the `k8s://` URI templates as
resources), `resources/read`, `prompts/list` and `prompts/get`. Errors keep
their codes (`resources/read` failures are `-32000`), every HTTP response is
`200`, and the `MCP-Protocol-Version` header isn't checked.

## Extensions

Optional protocol extensions are declared under `capabilities.extensions` in
the `server/discover` result. mcp-k8s serves one, the
[Skills](./skills.md) extension (`io.modelcontextprotocol/skills`) with the
bundled skills. Extensions are part of the protocol from 2026-07-28, so the
server serves them on that revision only: the 2025-11-25 `initialize` result
declares none, and their methods are method not found there.

Extensions plug into the dispatch through the library's `mcp::Extension`
trait (`SkillRegistry` implements it): one is offered every request the core
methods don't serve and every `resources/read` of a URI that isn't `k8s://`,
it adds its resources to `resources/list`, and its results get the same
envelope as core results.

## For library users

An embedder that runs its own MCP server (deckwatch, for example) can serve
both revisions with the library's helpers, all available without the
`server` feature:

| Module | What it gives you |
|---|---|
| `mcp::revision` | Version constants (`LATEST_PROTOCOL_VERSION`, `SUPPORTED_PROTOCOL_VERSIONS`, ...), the `_meta` keys (`META_PROTOCOL_VERSION`, `META_CLIENT_CAPABILITIES`, `META_SERVER_INFO`, ...), `classify_request` (which revision serves a request, or why it's rejected, with the HTTP status), `RequestMeta`, `complete_result` and `MethodResult` (the result envelope), `CacheHint`/`CacheScope`, `ServerCapabilities`, `DiscoverResult`, `Implementation` |
| `mcp::streamable_http` | The header names, `mcp_name_field`, `decode_header_value`, and `status_for_error` (the HTTP status of a handler's JSON-RPC error) |
| `mcp::extension` | `Extension`, `ExtensionRequest`, `Extensions`; `skills::SkillRegistry` is an `Extension` |
| `mcp::JsonRpcError` | The error codes (`HEADER_MISMATCH`, `UNSUPPORTED_PROTOCOL_VERSION`, ...) and constructors (`header_mismatch`, `missing_required_client_capability`, `unsupported_protocol_version`, `resource_not_found`, ...) |

The rustdoc of `mcp_k8s::mcp::revision` has a complete example; the
binary's `dispatch` in `src/main.rs` is a working one.
