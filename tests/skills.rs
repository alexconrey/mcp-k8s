//! The bundled skills (the CI lint for `skills/`), and the Skills extension
//! end to end through a JSON-RPC harness.
//!
//! `rpc` below stands in for a 2026-07-28 server: it routes a request to
//! `SkillRegistry::handle` and wraps the result in a JSON-RPC response, as the
//! binary's dispatch does for the extension's methods.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use mcp_k8s::mcp::{error_response, method_not_found, success_response, JsonRpcRequest};
use mcp_k8s::permissions::ActionPermissions;
use mcp_k8s::skills::{self, lint, SkillRegistry};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// Every tool, including those an operator can disable.
fn all_tools() -> Vec<Value> {
    mcp_k8s::mcp::tool_definitions(&ActionPermissions::default().with_apply_manifest(true))
}

fn skills_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("skills")
}

/// Every non-hidden file below `dir`, by `/`-separated relative path.
fn files_on_disk(dir: &Path, prefix: &str, out: &mut BTreeMap<String, Vec<u8>>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().into_string().unwrap();
        if name.starts_with('.') {
            continue;
        }
        let relative = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        if entry.file_type().unwrap().is_dir() {
            files_on_disk(&entry.path(), &relative, out);
        } else {
            out.insert(relative, std::fs::read(entry.path()).unwrap());
        }
    }
}

fn sha256(bytes: &[u8]) -> String {
    let hex: String = Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("sha256:{hex}")
}

/// A test-only stand-in for a 2026-07-28 server's dispatch of the
/// extension's methods.
fn rpc(registry: &SkillRegistry, request: Value) -> Value {
    let request: JsonRpcRequest = serde_json::from_value(request).unwrap();
    let response = match registry.handle(&request.method, &request.params) {
        Some(Ok(result)) => success_response(&request, result),
        Some(Err(e)) => error_response(&request, e.code(), &e.to_string()),
        None => method_not_found(&request),
    };
    serde_json::to_value(response).unwrap()
}

fn request(id: u64, method: &str, mut params: Value) -> Value {
    params["_meta"] = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientInfo": { "name": "ExampleClient", "version": "1.0.0" },
        "io.modelcontextprotocol/clientCapabilities": {}
    });
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

/// The result of a successful response, after checking the envelope.
fn result(response: Value, id: u64) -> Value {
    assert_eq!(response["jsonrpc"], "2.0");
    assert_eq!(response["id"], id);
    assert!(response.get("error").is_none(), "{response}");
    let result = response["result"].clone();
    assert_eq!(result["resultType"], "complete");
    assert!(result["ttlMs"].is_u64());
    assert!(matches!(
        result["cacheScope"].as_str(),
        Some("public" | "private")
    ));
    result
}

// ---------------------------------------------------------------------------
// The bundled skills
// ---------------------------------------------------------------------------

#[test]
fn the_embedded_skills_are_the_skills_directory() {
    let mut on_disk = BTreeMap::new();
    files_on_disk(&skills_dir(), "", &mut on_disk);

    let registry = SkillRegistry::bundled();
    let mut embedded = BTreeMap::new();
    for skill in registry.skills() {
        for file in skill.files() {
            embedded.insert(
                format!("{}/{}", skill.path(), file.path()),
                file.bytes().to_vec(),
            );
        }
    }
    // Also catches stray files directly under skills/, which belong to no skill.
    assert_eq!(
        on_disk.keys().collect::<Vec<_>>(),
        embedded.keys().collect::<Vec<_>>(),
        "every file under skills/ must belong to a skill directory"
    );
    assert_eq!(on_disk, embedded, "the embedded bytes are stale: rebuild");

    let directories: Vec<String> = std::fs::read_dir(skills_dir())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|name| !name.starts_with('.'))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    assert_eq!(skills::bundled_names(), directories);
    for skill in registry.skills() {
        assert_eq!(
            skill.name(),
            skill.path(),
            "the name must equal the directory"
        );
    }
}

#[test]
fn the_bundled_skills_pass_the_lint() {
    let tools = all_tools();
    let registry = SkillRegistry::bundled();
    assert!(!registry.is_empty());
    let mut issues = Vec::new();
    for skill in registry.skills() {
        issues.extend(
            lint::check(skill, &tools)
                .into_iter()
                .map(|issue| format!("skills/{}/{issue}", skill.path())),
        );
        assert!(skill.files().count() <= skills::MAX_FILES);
        assert!(skill.total_size() <= lint::HOST_MAX_SKILL_BYTES);
    }
    assert!(issues.is_empty(), "lint issues:\n{}", issues.join("\n"));
}

#[test]
fn descriptions_say_when_to_pick_the_skill() {
    let registry = SkillRegistry::bundled();
    let description = |name: &str| registry.get(name).unwrap().description().to_string();

    let troubleshoot = description("troubleshoot-workload");
    for term in [
        "Use when",
        "CrashLoopBackOff",
        "ImagePullBackOff",
        "OOMKilled",
        "Pending",
        "probes",
        "Job",
    ] {
        assert!(troubleshoot.contains(term), "troubleshoot-workload: {term}");
    }
    let rollout = description("safe-rollout");
    for term in [
        "Use when",
        "image",
        "roll back",
        "Deployment",
        "StatefulSet",
    ] {
        assert!(rollout.contains(term), "safe-rollout: {term}");
    }
}

#[test]
fn the_skills_use_the_tools_their_workflows_need() {
    let registry = SkillRegistry::bundled();
    let mentions = |name: &str| lint::mentioned_identifiers(registry.get(name).unwrap());
    let text = |name: &str| -> String {
        registry
            .get(name)
            .unwrap()
            .files()
            .map(|f| f.text())
            .collect()
    };

    let troubleshoot = mentions("troubleshoot-workload");
    for tool in [
        "get_pod",
        "get_pod_logs",
        "get_events",
        "get_deployment",
        "get_statefulset",
        "get_job",
        "get_node",
        "get_node_metrics",
        "get_metrics",
        "list_resourcequotas",
        "get_resource_json",
    ] {
        assert!(troubleshoot.contains(tool), "troubleshoot-workload: {tool}");
    }
    let troubleshoot_text = text("troubleshoot-workload");
    assert!(troubleshoot_text.contains("`previous: true`"));
    assert!(troubleshoot_text.contains("Don't change anything without telling the user"));
    assert!(troubleshoot_text.contains("## Stop conditions"));

    let rollout = mentions("safe-rollout");
    for tool in [
        "get_deployment_history",
        "update_deployment",
        "update_statefulset",
        "rollback_deployment",
        "list_pdbs",
        "list_hpas",
        "watch_resource",
        "get_events",
    ] {
        assert!(rollout.contains(tool), "safe-rollout: {tool}");
    }
    assert!(text("safe-rollout").contains("Don't change anything without telling the user"));
}

#[test]
fn manifest_digests_are_the_sha256_of_the_served_bytes() {
    let registry = SkillRegistry::bundled();
    let mut on_disk = BTreeMap::new();
    files_on_disk(&skills_dir(), "", &mut on_disk);

    let list = result(rpc(&registry, request(1, "skills/list", json!({}))), 1);
    let mut checked = 0;
    for entry in list["skills"].as_array().unwrap() {
        for resource in entry["resources"].as_array().unwrap() {
            let uri = resource["uri"].as_str().unwrap();
            let read = result(
                rpc(
                    &registry,
                    request(2, "resources/read", json!({ "uri": uri })),
                ),
                2,
            );
            let content = &read["contents"][0];
            assert_eq!(content["uri"], uri);
            let served = content["text"].as_str().unwrap().as_bytes();
            assert_eq!(resource["size"], served.len(), "{uri}");
            assert_eq!(resource["digest"], sha256(served), "{uri}");
            let path = uri.strip_prefix("skill://").unwrap();
            assert_eq!(resource["digest"], sha256(&on_disk[path]), "{uri}");
            checked += 1;
        }
    }
    assert_eq!(checked, on_disk.len());
}

// ---------------------------------------------------------------------------
// The extension over JSON-RPC, as a host uses it
// ---------------------------------------------------------------------------

/// The specification's "Example Message Flow", against the bundled skills:
/// list, load (read and verify `SKILL.md`), browse a directory, read a
/// supporting file, refresh with `skills/get`.
#[test]
fn a_host_lists_loads_and_verifies_a_skill() {
    let registry = SkillRegistry::bundled();

    let list = result(rpc(&registry, request(2, "skills/list", json!({}))), 2);
    assert!(list.get("nextCursor").is_none());
    let entries = list["skills"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    for entry in entries {
        let name = entry["frontmatter"]["name"].as_str().unwrap();
        assert_eq!(entry["uri"], format!("skill://{name}/SKILL.md"));
        assert!(entry["frontmatter"]["description"].is_string());
        let resources = entry["resources"].as_array().unwrap();
        assert!(resources.iter().any(|r| r["uri"] == entry["uri"]));
        for r in resources {
            let digest = r["digest"].as_str().unwrap();
            assert_eq!(digest.len(), 71);
            assert!(digest.starts_with("sha256:"));
            assert!(digest[7..]
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
            assert!(r["size"].is_u64());
        }
    }
    let entry = entries
        .iter()
        .find(|e| e["frontmatter"]["name"] == "troubleshoot-workload")
        .unwrap()
        .clone();
    let manifest: BTreeMap<String, (String, u64)> = entry["resources"]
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

    // Load: read SKILL.md, verify it, and compare its frontmatter with the entry.
    let read = result(
        rpc(
            &registry,
            request(3, "resources/read", json!({ "uri": entry["uri"] })),
        ),
        3,
    );
    let content = &read["contents"][0];
    assert_eq!(content["mimeType"], "text/markdown");
    let text = content["text"].as_str().unwrap();
    verify(entry["uri"].as_str().unwrap(), text);
    let yaml = text
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---\n"))
        .map(|(yaml, _)| yaml)
        .unwrap();
    let frontmatter: Value = serde_saphyr::from_str(yaml).unwrap();
    assert_eq!(frontmatter, entry["frontmatter"]);

    // Browse the skill's root, then its references/ directory.
    let root = result(
        rpc(
            &registry,
            request(
                4,
                "resources/directory/read",
                json!({ "uri": "skill://troubleshoot-workload" }),
            ),
        ),
        4,
    );
    let children: Vec<(&str, &str)> = root["resources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["name"].as_str().unwrap(), r["mimeType"].as_str().unwrap()))
        .collect();
    assert_eq!(
        children,
        [
            ("SKILL.md", "text/markdown"),
            ("references", "inode/directory")
        ]
    );
    let references = result(
        rpc(
            &registry,
            request(
                5,
                "resources/directory/read",
                json!({ "uri": "skill://troubleshoot-workload/references" }),
            ),
        ),
        5,
    );
    let listed = references["resources"].as_array().unwrap();
    assert!(!listed.is_empty());
    for child in listed {
        let uri = child["uri"].as_str().unwrap();
        assert!(manifest.contains_key(uri), "{uri} isn't in the manifest");
        assert_eq!(child["size"], manifest[uri].1);
        // Read each supporting file and verify it against the held entry.
        let read = result(
            rpc(
                &registry,
                request(6, "resources/read", json!({ "uri": uri })),
            ),
            6,
        );
        verify(uri, read["contents"][0]["text"].as_str().unwrap());
    }

    // Refresh: skills/get returns the same entry.
    let got = result(
        rpc(
            &registry,
            request(7, "skills/get", json!({ "uri": entry["uri"] })),
        ),
        7,
    );
    assert_eq!(got["skill"], entry);
    assert!(got.get("nextCursor").is_none());
}

#[test]
fn errors_are_invalid_params() {
    let registry = SkillRegistry::bundled();
    let cases = [
        (
            "skills/get",
            json!({ "uri": "skill://no-such-skill/SKILL.md" }),
        ),
        ("skills/get", json!({})),
        ("skills/list", json!({ "cursor": "not-a-cursor" })),
        (
            "resources/read",
            json!({ "uri": "skill://safe-rollout/missing.md" }),
        ),
        (
            "resources/directory/read",
            json!({ "uri": "skill://safe-rollout/SKILL.md" }),
        ),
        (
            "resources/directory/read",
            json!({ "uri": "skill://no-such-skill" }),
        ),
    ];
    for (i, (method, params)) in cases.into_iter().enumerate() {
        let id = i as u64;
        let response = rpc(&registry, request(id, method, params.clone()));
        assert_eq!(response["id"], id);
        assert!(response.get("result").is_none(), "{method} {params}");
        assert_eq!(response["error"]["code"], -32602, "{method} {params}");
        assert!(response["error"]["message"].as_str().unwrap().len() > 5);
    }
    // Methods outside the extension aren't the registry's.
    let response = rpc(&registry, request(9, "tools/list", json!({})));
    assert_eq!(response["error"]["code"], -32601);
}

#[test]
fn embedders_serve_bundled_and_their_own_skills() {
    let mut registry = SkillRegistry::new().with_page_size(1);
    registry.add_bundled("safe-rollout").unwrap();
    let skill = skills::Skill::from_files(
        "acme/deploy-app",
        [
            (
                "SKILL.md",
                "---\nname: deploy-app\ndescription: Deploy an application. Use when shipping.\n---\n\nRead [the checklist](references/checklist.md).\n",
            ),
            ("references/checklist.md", "Use `get_deployment`.\n"),
        ],
    )
    .unwrap();
    assert!(lint::check(&skill, &all_tools()).is_empty());
    registry.add(skill).unwrap();

    // Two pages of one skill each.
    let first = result(rpc(&registry, request(1, "skills/list", json!({}))), 1);
    assert_eq!(
        first["skills"][0]["uri"],
        "skill://acme/deploy-app/SKILL.md"
    );
    let cursor = first["nextCursor"].clone();
    let second = result(
        rpc(
            &registry,
            request(2, "skills/list", json!({ "cursor": cursor })),
        ),
        2,
    );
    assert_eq!(second["skills"][0]["uri"], "skill://safe-rollout/SKILL.md");
    assert!(second.get("nextCursor").is_none());

    // The prefix is a directory too.
    let acme = result(
        rpc(
            &registry,
            request(
                3,
                "resources/directory/read",
                json!({ "uri": "skill://acme" }),
            ),
        ),
        3,
    );
    assert_eq!(acme["resources"][0]["uri"], "skill://acme/deploy-app");

    // A plugin's skill goes away when the plugin is disabled.
    registry.remove("acme/deploy-app").unwrap();
    let response = rpc(
        &registry,
        request(
            4,
            "skills/get",
            json!({ "uri": "skill://acme/deploy-app/SKILL.md" }),
        ),
    );
    assert_eq!(response["error"]["code"], -32602);
}
