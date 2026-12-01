# Skills

mcp-k8s ships [Agent Skills](https://agentskills.io/specification):
step-by-step Kubernetes playbooks that an agent loads only when a task calls
for them. They're served over MCP with the
[Skills extension](https://modelcontextprotocol.io/extensions/skills/overview)
(`io.modelcontextprotocol/skills`). The engine is part of the `mcp_k8s`
library, so applications that embed it can serve the bundled skills and their
own.

## Bundled skills

| Skill | Use it when |
|---|---|
| `troubleshoot-workload` | A Deployment, StatefulSet, DaemonSet, Job or Pod is failing: `CrashLoopBackOff`, `ImagePullBackOff`, `OOMKilled`, `Pending`, probe failures, a stuck rollout, a failing Job. A read-only triage that ends in a root cause, the evidence and a proposed fix. |
| `safe-rollout` | Changing a running workload: a new image, environment variables, ConfigMap or Secret data, resources or probes. Pre-flight checks (history, disruption budgets, replicas, autoscaling, quota), the change, a watched rollout, verification, and a rollback with `rollback_deployment` on failure. |

Both name only mcp-k8s tools, hold nothing specific to an environment, and
tell the agent not to change anything without telling the user. A skill grants
nothing: every write still goes through the server's permissions, namespace
allowlist and workload guardrails.

The sources are in the repository's top-level
[`skills/`](https://github.com/alexconrey/mcp-k8s/tree/main/skills)
directory, embedded into the library at build time. Each skill's `SKILL.md` is
served at `skill://<name>/SKILL.md`, and its other files next to it, for
example `skill://troubleshoot-workload/references/crashes.md`.

## How clients get them

The extension is defined for MCP protocol revision 2026-07-28. A server that
serves skills:

- declares the `resources` capability and
  `extensions["io.modelcontextprotocol/skills"] = {"directoryRead": true}` in
  `server/discover`;
- answers `skills/list` (each skill's frontmatter and a manifest of its files
  with SHA-256 digests and sizes, paginated), `skills/get` (one skill by the
  URI of its `SKILL.md`), `resources/read` of `skill://` URIs, and
  `resources/directory/read` (the direct children of a directory);
- lists each skill's `SKILL.md` in `resources/list`.

Hosts verify every file they read against the manifest, and an approval of a
skill is bound to its digests, so a changed skill asks for approval again.

The `mcp-k8s` server serves the bundled skills this way to clients that speak
protocol 2026-07-28, on stdio and over HTTP (see
[Protocol Support](./protocol.md)): `server/discover` declares the extension,
and the results carry `ttlMs: 300000` and `cacheScope: "public"`. Clients on
2025-11-25 (the `initialize` handshake) don't see the extension, since
extensions are part of the protocol from 2026-07-28.

## Serving skills from an embedding application

`mcp_k8s::skills::SkillRegistry` holds the skills and answers the extension's
requests with pure functions: no I/O and no global state.

```rust
use mcp_k8s::skills::{Skill, SkillRegistry};

let mut registry = SkillRegistry::new();

// A skill bundled with the library.
registry.add_bundled("safe-rollout")?;

// Your own skills, from files in memory (here embedded with include_str!).
registry.add(Skill::from_files(
    "deploy-app",
    [
        ("SKILL.md", include_str!("../skills/deploy-app/SKILL.md")),
        ("references/checklist.md", include_str!("../skills/deploy-app/references/checklist.md")),
    ],
)?)?;
```

`SkillRegistry::bundled()` serves every bundled skill, and
`skills::bundled_names()` lists them.

**Skills that come and go**, such as a plugin's skills while the plugin is
enabled: add them when it's enabled and remove them when it's disabled. The
registry is plain data (`Clone`, `Send`, `Sync`, contents shared), so keep it
behind a lock or build a new one and swap it in.

```rust
registry.add(Skill::from_files("rds-provision", plugin_files)?)?;
// ...
registry.remove("rds-provision");
```

A skill path may have an organizational prefix: `Skill::from_files("plugins/rds/provision", files)`
is the skill `provision` at `skill://plugins/rds/provision/SKILL.md`, and
`skill://plugins` and `skill://plugins/rds` are directories. One skill's
directory can't contain another registered skill.

**Serving requests.** `SkillRegistry` implements `mcp_k8s::mcp::Extension`,
so with the library's protocol helpers it's one line: put it in your
`Extensions` list (`Extensions::new().with(registry)`), which declares it in
`server/discover`, routes its requests and lists its `SKILL.md` files (see
[Protocol Support](./protocol.md#for-library-users)); the `mcp-k8s` binary
does exactly that. By hand: declare the capability in your
`server/discover` result, route the extension's methods to the registry, and
add the skills to `resources/list`:

```rust
use mcp_k8s::skills::SkillRegistry;
use serde_json::{Map, Value};

fn declare(registry: &SkillRegistry, capabilities: &mut Map<String, Value>) {
    // Adds "resources": {} if missing, and the extension's entry.
    registry.declare_capability(capabilities);
}

fn route(registry: &SkillRegistry, method: &str, params: &Value) -> Option<Result<Value, (i32, String)>> {
    // skills/list, skills/get, resources/directory/read, and resources/read
    // of skill:// URIs. None: not the extension's, handle it yourself.
    let outcome = registry.handle(method, params)?;
    Some(outcome.map_err(|e| (e.code(), e.to_string())))
}

fn list_resources(registry: &SkillRegistry, resources: &mut Vec<Value>) {
    resources.extend(registry.resources());
}
```

Results carry `resultType: "complete"`, `ttlMs` (five minutes by default) and
`cacheScope` (`public` by default); a failed request is a `RequestError`,
always the JSON-RPC code `-32602`. If the skills you serve depend on the
caller, set `with_cache_scope(CacheScope::Private)`. `with_ttl_ms` and
`with_page_size` (100 by default) tune the rest.

## Writing a skill

`Skill::from_files` refuses a skill that breaks these rules, which follow the
Agent Skills format and the extension:

- `SKILL.md` at the root, starting with YAML frontmatter that has `name` and
  `description`. The name uses lowercase letters, digits and single hyphens
  (at most 64 characters) and must equal the skill's directory name. The
  description says what the skill does and when to use it ("Use when ..."),
  in at most 1024 characters.
- Text files only: UTF-8 without control characters other than tab, line feed
  and carriage return.
- Relative file paths without `.` or `..` segments or hidden names, using
  ASCII letters, digits, `-`, `_`, `.` and `~`.
- At most 512 files and 16 MiB per skill.

Hosts compare the frontmatter they parse from `SKILL.md` with the one in the
manifest, field by field. The registry reads it as YAML 1.2 (booleans are only
`true` and `false`; merge keys and custom tags are refused) and keeps every
field. Keep the values to strings and maps of strings, and quote anything
that looks like a number, a boolean or a date.

`mcp_k8s::skills::lint` has stricter checks for your tests, which CI runs on
the bundled skills:

- common host limits: 100 KB per file and 400 KB per skill, and `SKILL.md`
  under 500 lines;
- only the frontmatter fields the Agent Skills spec defines;
- relative references (links, and `.md` paths in inline code) resolve inside
  the skill, against its root;
- every tool a skill names in inline code (a snake_case identifier such as
  `get_pod_logs`) is a tool or a tool argument.

```rust
use mcp_k8s::skills::lint;

let tools = my_tool_definitions(); // as tools/list returns them, every tool
for skill in registry.skills() {
    let issues = lint::check(skill, &tools);
    assert!(issues.is_empty(), "{issues:?}");
}
```

## Adding a bundled skill

1. Add `skills/<name>/SKILL.md`, and any supporting files (for example
   `references/`), following the rules above. Keep it generic: no cluster,
   registry or company names.
2. Run `cargo test --test skills`. It checks that every bundled skill is valid
   and lint-clean, that the embedded files match `skills/`, and that the
   manifests match the bytes served.
3. List it on this page and in the README, and add a CHANGELOG entry.
