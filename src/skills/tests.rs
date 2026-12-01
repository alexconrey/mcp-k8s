//! Unit tests: validation, manifests, the handlers (against the examples in
//! the extension's specification), pagination and the lint checks.

use serde_json::{json, Value};

use super::lint;
use super::{
    bundled_names, CacheScope, RequestError, Skill, SkillError, SkillRegistry, DIRECTORY_MIME_TYPE,
    EXTENSION_ID, MAX_FILES, MAX_TOTAL_BYTES,
};

fn skill_md(name: &str) -> String {
    format!(
        "---\nname: {name}\ndescription: Does {name} things. Use when testing.\n---\n\n# {name}\n"
    )
}

fn minimal(path: &str) -> Skill {
    let name = path.rsplit('/').next().unwrap();
    Skill::from_files(path, [("SKILL.md", skill_md(name))]).unwrap()
}

fn build(path: &str, files: &[(&str, &str)]) -> Result<Skill, SkillError> {
    Skill::from_files(path, files.iter().map(|(p, c)| (*p, *c)))
}

fn registry(skills: Vec<Skill>) -> SkillRegistry {
    let mut registry = SkillRegistry::new();
    for skill in skills {
        registry.add(skill).unwrap();
    }
    registry
}

// ---------------------------------------------------------------------------
// The examples in the specification (specification/beta/skills.mdx). Their
// file contents are given there, and so are their digests and sizes.
// ---------------------------------------------------------------------------

const PDF_SKILL_MD: &str = "---\nname: pdf-processing\ndescription: Extract, fill, and assemble PDF documents\n---\n\n# PDF processing\n\nChoose the matching template from `templates/`.\n";
const INVOICE: &str = "# Invoice\n\nCustomer:\nAmount:\n";
const PURCHASE_ORDER: &str = "# Purchase order\n\nSupplier:\nItems:\n";
const CREDIT_NOTE: &str = "# Credit note\n\nInvoice:\nCredit amount:\n";

fn pdf_processing(with_credit_note: bool) -> Skill {
    let mut files = vec![
        ("SKILL.md", PDF_SKILL_MD),
        ("templates/invoice.md", INVOICE),
        ("templates/purchase-order.md", PURCHASE_ORDER),
    ];
    if with_credit_note {
        files.push(("templates/credit-note.md", CREDIT_NOTE));
    }
    build("pdf-processing", &files).unwrap()
}

fn spec_entry(with_credit_note: bool) -> Value {
    let mut resources = vec![
        json!({
            "uri": "skill://pdf-processing/SKILL.md",
            "digest": "sha256:99b737495721155ece826d57521e2d66141ebdc1344a400487481ea2642ab19e",
            "size": 151
        }),
        json!({
            "uri": "skill://pdf-processing/templates/invoice.md",
            "digest": "sha256:61f4ea6d2c75fde1b4977219e7e3107d491c3c26aefb6686e84d6281c088d9ee",
            "size": 29
        }),
        json!({
            "uri": "skill://pdf-processing/templates/purchase-order.md",
            "digest": "sha256:f2ff774b1737ff3dec81c47946f9976f18a1a9f69dda0a81f22eabd95173c158",
            "size": 35
        }),
    ];
    if with_credit_note {
        // Sorted by URI, so credit-note.md comes first among the templates.
        resources.insert(
            1,
            json!({
                "uri": "skill://pdf-processing/templates/credit-note.md",
                "digest": "sha256:766bffa8d4908ce897e1727ca22e4bf0fa796620b35218ce2132a124545626f1",
                "size": 39
            }),
        );
    }
    json!({
        "uri": "skill://pdf-processing/SKILL.md",
        "frontmatter": {
            "name": "pdf-processing",
            "description": "Extract, fill, and assemble PDF documents"
        },
        "resources": resources
    })
}

#[test]
fn skills_list_matches_the_example_message_flow() {
    let registry = registry(vec![pdf_processing(false)]);
    let result = registry.list_skills(&json!({})).unwrap();
    assert_eq!(
        result,
        json!({
            "resultType": "complete",
            "skills": [spec_entry(false)],
            "ttlMs": 300000,
            "cacheScope": "public"
        })
    );
}

#[test]
fn skills_get_matches_the_specification_examples() {
    let uri = json!({ "uri": "skill://pdf-processing/SKILL.md" });
    for with_credit_note in [false, true] {
        let registry = registry(vec![pdf_processing(with_credit_note)]);
        assert_eq!(
            registry.get_skill(&uri).unwrap(),
            json!({
                "resultType": "complete",
                "skill": spec_entry(with_credit_note),
                "ttlMs": 300000,
                "cacheScope": "public"
            })
        );
    }
}

#[test]
fn resources_read_matches_the_example_message_flow() {
    let registry = registry(vec![pdf_processing(false)]);
    let params = json!({
        "_meta": { "io.modelcontextprotocol/protocolVersion": "2026-07-28" },
        "uri": "skill://pdf-processing/SKILL.md"
    });
    assert_eq!(
        registry.read_resource(&params).unwrap().unwrap(),
        json!({
            "resultType": "complete",
            "contents": [{
                "uri": "skill://pdf-processing/SKILL.md",
                "mimeType": "text/markdown",
                "text": PDF_SKILL_MD
            }],
            "ttlMs": 300000,
            "cacheScope": "public"
        })
    );
}

/// The directory examples, which list `uri`, `name` and `mimeType`. Files
/// also carry their `size` here (an optional `Resource` field).
#[test]
fn directory_read_matches_the_specification_examples() {
    let strip_sizes = |mut result: Value| {
        for child in result["resources"].as_array_mut().unwrap() {
            child.as_object_mut().unwrap().remove("size");
        }
        result
    };
    let params = json!({ "uri": "skill://pdf-processing/templates" });

    // "Reading Directories": two files and a subdirectory.
    let skill = build(
        "pdf-processing",
        &[
            ("SKILL.md", PDF_SKILL_MD),
            ("templates/invoice.md", INVOICE),
            ("templates/purchase-order.md", PURCHASE_ORDER),
            ("templates/regional/eu.md", "# EU\n"),
        ],
    )
    .unwrap();
    let result = registry(vec![skill]).read_directory(&params).unwrap();
    assert_eq!(result["resources"][0]["size"], 29);
    assert_eq!(
        strip_sizes(result),
        json!({
            "resultType": "complete",
            "resources": [
                { "uri": "skill://pdf-processing/templates/invoice.md", "name": "invoice.md", "mimeType": "text/markdown" },
                { "uri": "skill://pdf-processing/templates/purchase-order.md", "name": "purchase-order.md", "mimeType": "text/markdown" },
                { "uri": "skill://pdf-processing/templates/regional", "name": "regional", "mimeType": "inode/directory" }
            ],
            "ttlMs": 300000,
            "cacheScope": "public"
        })
    );

    // "Example Message Flow": the server has added credit-note.md.
    let result = registry(vec![pdf_processing(true)])
        .read_directory(&params)
        .unwrap();
    assert_eq!(
        strip_sizes(result),
        json!({
            "resultType": "complete",
            "resources": [
                { "uri": "skill://pdf-processing/templates/credit-note.md", "name": "credit-note.md", "mimeType": "text/markdown" },
                { "uri": "skill://pdf-processing/templates/invoice.md", "name": "invoice.md", "mimeType": "text/markdown" },
                { "uri": "skill://pdf-processing/templates/purchase-order.md", "name": "purchase-order.md", "mimeType": "text/markdown" }
            ],
            "ttlMs": 300000,
            "cacheScope": "public"
        })
    );
}

#[test]
fn errors_match_the_specification_examples() {
    let registry = registry(vec![pdf_processing(false)]);

    let err = registry
        .get_skill(&json!({ "uri": "skill://acme/billing/chargebacks/SKILL.md" }))
        .unwrap_err();
    assert_eq!(err.code(), -32602);
    assert_eq!(
        err.to_string(),
        "No skill is served at skill://acme/billing/chargebacks/SKILL.md"
    );

    let err = registry
        .read_directory(&json!({ "uri": "skill://pdf-processing/SKILL.md" }))
        .unwrap_err();
    assert_eq!(err.code(), -32602);
    assert_eq!(
        err.to_string(),
        "skill://pdf-processing/SKILL.md is not a directory resource"
    );

    let err = registry
        .read_resource(&json!({ "uri": "skill://pdf-processing/templates/missing.md" }))
        .unwrap()
        .unwrap_err();
    assert_eq!(err.code(), -32602);
}

#[test]
fn the_capability_is_resources_plus_the_extension() {
    let registry = SkillRegistry::new();
    assert_eq!(
        registry.capability(),
        (EXTENSION_ID, json!({ "directoryRead": true }))
    );

    let mut caps = serde_json::Map::new();
    registry.declare_capability(&mut caps);
    assert_eq!(
        Value::Object(caps),
        json!({
            "resources": {},
            "extensions": { "io.modelcontextprotocol/skills": { "directoryRead": true } }
        })
    );

    // Existing settings and other extensions are kept.
    let mut caps = json!({
        "tools": {},
        "resources": { "subscribe": true },
        "extensions": { "com.example/other": {} }
    })
    .as_object()
    .unwrap()
    .clone();
    registry.declare_capability(&mut caps);
    assert_eq!(caps["resources"], json!({ "subscribe": true }));
    assert_eq!(caps["extensions"]["com.example/other"], json!({}));
    assert_eq!(
        caps["extensions"][EXTENSION_ID],
        json!({ "directoryRead": true })
    );
}

// ---------------------------------------------------------------------------
// Building skills
// ---------------------------------------------------------------------------

#[test]
fn a_skill_keeps_every_frontmatter_field() {
    let skill = build(
        "acme/billing/refunds",
        &[(
            "SKILL.md",
            "---\nname: refunds\ndescription: Process customer refund requests per company policy\nlicense: Apache-2.0\nmetadata:\n  author: example-org\n  version: \"1.0\"\nx-custom:\n  nested: [1, 2]\n  flag: true\n---\n\nBody\n",
        )],
    )
    .unwrap();
    assert_eq!(skill.path(), "acme/billing/refunds");
    assert_eq!(skill.name(), "refunds");
    assert_eq!(skill.uri(), "skill://acme/billing/refunds/SKILL.md");
    assert_eq!(skill.root_uri(), "skill://acme/billing/refunds");
    assert_eq!(
        Value::Object(skill.frontmatter().clone()),
        json!({
            "name": "refunds",
            "description": "Process customer refund requests per company policy",
            "license": "Apache-2.0",
            "metadata": { "author": "example-org", "version": "1.0" },
            "x-custom": { "nested": [1, 2], "flag": true }
        })
    );
}

#[test]
fn frontmatter_follows_yaml_1_2_scalars() {
    let skill = build(
        "s",
        &[(
            "SKILL.md",
            "---\r\nname: s\r\ndescription: 'Quoted: with a colon'\r\nyes-no: yes\r\nempty:\r\nnumber: 1.5\r\n---\r\nBody\r\n",
        )],
    )
    .unwrap();
    let fm = skill.frontmatter();
    assert_eq!(fm["description"], "Quoted: with a colon");
    assert_eq!(fm["yes-no"], "yes", "YAML 1.1 booleans stay strings");
    assert_eq!(fm["empty"], Value::Null);
    assert_eq!(fm["number"], 1.5);
}

#[test]
fn skill_paths_are_checked() {
    let too_long = "x".repeat(65);
    let longest = "x".repeat(64);
    for path in [
        "",
        "/s",
        "s/",
        "a//s",
        "S",
        "my_skill",
        "-s",
        "s-",
        "a--b",
        ".hidden/s",
        "Acme/s",
        "a b/s",
        too_long.as_str(),
    ] {
        let err = Skill::from_files(path, [("SKILL.md", skill_md("s"))]).unwrap_err();
        assert!(
            matches!(err, SkillError::InvalidPath { .. }),
            "{path:?}: {err}"
        );
    }
    for path in ["s", "team.a/s", "a_b/c-d/s", longest.as_str()] {
        let name = path.rsplit('/').next().unwrap();
        Skill::from_files(path, [("SKILL.md", skill_md(name))])
            .unwrap_or_else(|e| panic!("{path}: {e}"));
    }
}

#[test]
fn file_paths_are_checked() {
    for path in [
        "",
        "/etc/passwd",
        "../escape.md",
        "a/../b.md",
        "./x.md",
        "a//b.md",
        "dir/",
        "a\\b.md",
        ".env",
        "dir/.hidden",
        "with space.md",
        "ünïcode.md",
        "c:x.md",
    ] {
        let err = build("s", &[("SKILL.md", &skill_md("s")), (path, "x")]).unwrap_err();
        assert!(
            matches!(err, SkillError::InvalidFilePath { .. }),
            "{path:?}: {err}"
        );
    }
    build(
        "s",
        &[
            ("SKILL.md", &skill_md("s")),
            ("references/A_b-c.d~1.md", "x"),
            ("LICENSE", "x"),
        ],
    )
    .unwrap();
}

#[test]
fn files_must_be_text() {
    let md = skill_md("s");
    let err = Skill::from_files(
        "s",
        [
            ("SKILL.md", md.as_bytes().to_vec()),
            ("bin", vec![0xff, 0xfe]),
        ],
    )
    .unwrap_err();
    assert!(matches!(err, SkillError::NotText { .. }), "{err}");
    for bad in ["nul\0", "esc\u{1b}[31m", "del\u{7f}", "c1\u{85}"] {
        let err = build("s", &[("SKILL.md", &md), ("f.txt", bad)]).unwrap_err();
        assert!(matches!(err, SkillError::NotText { .. }), "{bad:?}: {err}");
    }
    build("s", &[("SKILL.md", &md), ("f.txt", "tab\tcr\r\nlf\n")]).unwrap();
}

#[test]
fn skill_md_and_the_tree_are_checked() {
    let md = skill_md("s");
    let err = build("s", &[("README.md", "x")]).unwrap_err();
    assert!(matches!(err, SkillError::MissingSkillMd { .. }), "{err}");
    let err = build("s", &[("sub/SKILL.md", &md)]).unwrap_err();
    assert!(matches!(err, SkillError::MissingSkillMd { .. }), "{err}");

    let err = build("s", &[("SKILL.md", &md), ("SKILL.md", &md)]).unwrap_err();
    assert!(matches!(err, SkillError::DuplicateFile { .. }), "{err}");

    let err = build("s", &[("SKILL.md", &md), ("ref", "x"), ("ref/a.md", "y")]).unwrap_err();
    assert_eq!(
        err,
        SkillError::FileDirectoryConflict {
            skill: "s".into(),
            path: "ref".into()
        }
    );

    // A nested SKILL.md is an ordinary supporting file.
    build("s", &[("SKILL.md", &md), ("sub/SKILL.md", &md)]).unwrap();
}

#[test]
fn frontmatter_is_checked() {
    let cases = [
        ("no frontmatter", "# Title\n"),
        ("unclosed", "---\nname: s\ndescription: d\n"),
        ("empty", "---\n---\n"),
        ("not a mapping", "---\n- a\n- b\n---\n"),
        ("invalid YAML", "---\nname: [s\ndescription: d\n---\n"),
        (
            "duplicate key",
            "---\nname: s\nname: s\ndescription: d\n---\n",
        ),
        (
            "merge key",
            "---\nbase: &b {a: 1}\nother:\n  <<: *b\nname: s\ndescription: d\n---\n",
        ),
        ("no name", "---\ndescription: d\n---\n"),
        ("name not a string", "---\nname: 42\ndescription: d\n---\n"),
        ("invalid name", "---\nname: Bad_Name\ndescription: d\n---\n"),
        ("no description", "---\nname: s\n---\n"),
        (
            "blank description",
            "---\nname: s\ndescription: '  '\n---\n",
        ),
        (
            "compatibility type",
            "---\nname: s\ndescription: d\ncompatibility: 3\n---\n",
        ),
        (
            "license type",
            "---\nname: s\ndescription: d\nlicense: [MIT]\n---\n",
        ),
        (
            "allowed-tools type",
            "---\nname: s\ndescription: d\nallowed-tools: [Read]\n---\n",
        ),
        (
            "metadata type",
            "---\nname: s\ndescription: d\nmetadata: x\n---\n",
        ),
        (
            "metadata value",
            "---\nname: s\ndescription: d\nmetadata:\n  version: 1.0\n---\n",
        ),
    ];
    for (case, text) in cases {
        let err = build("s", &[("SKILL.md", text)]).unwrap_err();
        assert!(
            matches!(err, SkillError::InvalidFrontmatter { .. }),
            "{case}: {err}"
        );
    }

    let long = format!("---\nname: s\ndescription: {}\n---\n", "d".repeat(1025));
    assert!(matches!(
        build("s", &[("SKILL.md", &long)]).unwrap_err(),
        SkillError::InvalidFrontmatter { .. }
    ));
    let max = format!("---\nname: s\ndescription: {}\n---\n", "é".repeat(1024));
    build("s", &[("SKILL.md", &max)]).unwrap();
    let compat = format!(
        "---\nname: s\ndescription: d\ncompatibility: {}\n---\n",
        "c".repeat(501)
    );
    assert!(build("s", &[("SKILL.md", &compat)]).is_err());

    let err = build("other", &[("SKILL.md", &skill_md("s"))]).unwrap_err();
    assert_eq!(
        err,
        SkillError::NameMismatch {
            skill: "other".into(),
            name: "s".into(),
            directory: "other".into()
        }
    );
}

#[test]
fn the_spec_limits_are_enforced() {
    let md = skill_md("s");
    let names: Vec<String> = (0..MAX_FILES).map(|i| format!("f/{i}.md")).collect();
    let mut files: Vec<(&str, &str)> = vec![("SKILL.md", &md)];
    files.extend(names.iter().take(MAX_FILES - 1).map(|n| (n.as_str(), "x")));
    assert_eq!(build("s", &files).unwrap().files().count(), MAX_FILES);
    files.push((names.last().unwrap(), "x"));
    assert_eq!(
        build("s", &files).unwrap_err(),
        SkillError::TooManyFiles { skill: "s".into() }
    );

    let big = "x".repeat(MAX_TOTAL_BYTES as usize - md.len());
    build("s", &[("SKILL.md", &md), ("big.txt", &big)]).unwrap();
    let bigger = format!("{big}x");
    assert_eq!(
        build("s", &[("SKILL.md", &md), ("big.txt", &bigger)]).unwrap_err(),
        SkillError::TooLarge { skill: "s".into() }
    );
}

#[test]
fn manifests_cover_the_bytes_served() {
    let skill = build(
        "s",
        &[
            ("SKILL.md", &skill_md("s")),
            ("empty.txt", ""),
            ("data.json", "{}\r\n"),
        ],
    )
    .unwrap();
    let empty = skill.file("empty.txt").unwrap();
    assert_eq!(
        empty.digest(),
        "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(empty.size(), 0);
    assert_eq!(empty.mime_type(), "text/plain");
    let json_file = skill.file("data.json").unwrap();
    assert_eq!(json_file.mime_type(), "application/json");
    assert_eq!(json_file.size(), 4);
    assert_eq!(
        skill.total_size(),
        skill.files().map(|f| f.size()).sum::<u64>()
    );

    let registry = registry(vec![skill.clone()]);
    for entry in skill.entry()["resources"].as_array().unwrap() {
        let read = registry
            .read_resource(&json!({ "uri": entry["uri"] }))
            .unwrap()
            .unwrap();
        let text = read["contents"][0]["text"].as_str().unwrap();
        assert_eq!(entry["size"], text.len());
        assert_eq!(entry["digest"], super::skill::digest_of(text.as_bytes()));
    }
}

// ---------------------------------------------------------------------------
// The registry
// ---------------------------------------------------------------------------

#[test]
fn registration_rejects_duplicates_and_nesting() {
    let mut registry = registry(vec![minimal("acme/s")]);
    assert_eq!(
        registry.add(minimal("acme/s")).unwrap_err(),
        SkillError::AlreadyRegistered("acme/s".into())
    );
    assert!(matches!(
        registry.add(minimal("acme/s/inner")).unwrap_err(),
        SkillError::Overlaps { .. }
    ));
    assert!(matches!(
        registry.add(minimal("acme")).unwrap_err(),
        SkillError::Overlaps { .. }
    ));
    // A shared prefix that isn't a parent directory is fine.
    registry.add(minimal("acme/s-two")).unwrap();
    registry.add(minimal("acme-s")).unwrap();
    assert_eq!(registry.len(), 3);

    assert_eq!(registry.remove("acme/s").unwrap().path(), "acme/s");
    assert!(registry.get("acme/s").is_none());
    registry.add(minimal("acme/s/inner")).unwrap();
    assert!(registry.remove("acme/s").is_none());
    assert!(!registry.is_empty());
}

#[test]
fn bundled_skills_are_available() {
    assert_eq!(bundled_names(), ["safe-rollout", "troubleshoot-workload"]);
    let all = SkillRegistry::bundled();
    assert_eq!(all.len(), 2);

    let mut one = SkillRegistry::new();
    one.add_bundled("safe-rollout").unwrap();
    assert_eq!(
        one.skills().map(Skill::path).collect::<Vec<_>>(),
        ["safe-rollout"]
    );
    assert_eq!(
        one.add_bundled("no-such-skill").unwrap_err(),
        SkillError::UnknownBundled("no-such-skill".into())
    );
}

#[test]
fn handle_routes_only_the_extension_methods() {
    let registry = registry(vec![pdf_processing(false)]);
    let uri = json!({ "uri": "skill://pdf-processing/SKILL.md" });
    assert!(registry.handle("skills/list", &json!({})).unwrap().is_ok());
    assert!(registry.handle("skills/get", &uri).unwrap().is_ok());
    assert!(registry.handle("resources/read", &uri).unwrap().is_ok());
    assert!(registry
        .handle(
            "resources/directory/read",
            &json!({ "uri": "skill://pdf-processing" })
        )
        .unwrap()
        .is_ok());

    // Other methods, and resources/read of other schemes, are the caller's.
    assert!(registry.handle("tools/list", &json!({})).is_none());
    assert!(registry
        .handle(
            "resources/read",
            &json!({ "uri": "k8s://default/pods/web" })
        )
        .is_none());
    assert!(registry.handle("resources/read", &json!({})).is_none());
}

#[test]
fn bad_params_are_invalid_params() {
    let registry = registry(vec![minimal("s")]);
    for params in [json!({}), json!({ "uri": 7 }), Value::Null] {
        assert!(matches!(
            registry.get_skill(&params).unwrap_err(),
            RequestError::InvalidParams(_)
        ));
        assert!(matches!(
            registry.read_directory(&params).unwrap_err(),
            RequestError::InvalidParams(_)
        ));
    }
    assert!(matches!(
        registry.list_skills(&json!({ "cursor": 1 })).unwrap_err(),
        RequestError::InvalidParams(_)
    ));
    // No params at all is fine for skills/list.
    assert!(registry.list_skills(&Value::Null).is_ok());

    for uri in [
        "skill://s",
        "skill://s/",
        "skill://s/SKILL.md/",
        "skill:///SKILL.md",
        "skill://other/SKILL.md",
        "skill://s/README.md",
        "file:///s/SKILL.md",
    ] {
        let err = registry.get_skill(&json!({ "uri": uri })).unwrap_err();
        assert!(matches!(err, RequestError::UnknownSkill(_)), "{uri}: {err}");
        assert_eq!(err.code(), -32602);
    }
}

#[test]
fn directories_are_the_skill_tree_and_the_prefixes_above_it() {
    let skill = build(
        "acme/billing/refunds",
        &[
            ("SKILL.md", &skill_md("refunds")),
            ("examples/email.md", "e"),
            ("examples/nested/deep.md", "d"),
            ("LICENSE", "l"),
        ],
    )
    .unwrap();
    let registry = registry(vec![
        skill,
        minimal("acme/support/tickets"),
        minimal("solo"),
    ]);
    let children = |uri: &str| -> Vec<(String, String)> {
        let result = registry.read_directory(&json!({ "uri": uri })).unwrap();
        result["resources"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r["uri"].as_str().unwrap().to_string(),
                    r["mimeType"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    };
    let dir = |uri: &str| (uri.to_string(), DIRECTORY_MIME_TYPE.to_string());
    let file = |uri: &str, mime: &str| (uri.to_string(), mime.to_string());

    assert_eq!(
        children("skill://acme/billing/refunds"),
        [
            file("skill://acme/billing/refunds/LICENSE", "text/plain"),
            file("skill://acme/billing/refunds/SKILL.md", "text/markdown"),
            dir("skill://acme/billing/refunds/examples"),
        ]
    );
    assert_eq!(
        children("skill://acme/billing/refunds/examples"),
        [
            file(
                "skill://acme/billing/refunds/examples/email.md",
                "text/markdown"
            ),
            dir("skill://acme/billing/refunds/examples/nested"),
        ]
    );
    assert_eq!(
        children("skill://acme"),
        [dir("skill://acme/billing"), dir("skill://acme/support")]
    );
    assert_eq!(
        children("skill://acme/billing"),
        [dir("skill://acme/billing/refunds")]
    );

    for uri in [
        "skill://",
        "skill://acme/",
        "skill://acme/billing/refunds/",
        "skill://nowhere",
        "skill://acme/billing/refunds/missing",
        "skill://acme/billing/refunds/exam",
        "k8s://default/pods",
    ] {
        let err = registry.read_directory(&json!({ "uri": uri })).unwrap_err();
        assert!(
            matches!(err, RequestError::ResourceNotFound(_)),
            "{uri}: {err}"
        );
    }
    let err = registry
        .read_directory(&json!({ "uri": "skill://acme/billing/refunds/LICENSE" }))
        .unwrap_err();
    assert!(matches!(err, RequestError::NotADirectory(_)), "{err}");
}

#[test]
fn resources_list_shows_each_skill_md() {
    let registry = registry(vec![pdf_processing(false), minimal("acme/s")]);
    assert_eq!(
        registry.resources(),
        [
            json!({
                "uri": "skill://acme/s/SKILL.md",
                "name": "s",
                "description": "Does s things. Use when testing.",
                "mimeType": "text/markdown",
                "size": skill_md("s").len()
            }),
            json!({
                "uri": "skill://pdf-processing/SKILL.md",
                "name": "pdf-processing",
                "description": "Extract, fill, and assemble PDF documents",
                "mimeType": "text/markdown",
                "size": 151
            }),
        ]
    );
}

#[test]
fn results_carry_the_configured_cache_hints() {
    let registry = registry(vec![minimal("s")])
        .with_ttl_ms(0)
        .with_cache_scope(CacheScope::Private);
    let uri = json!({ "uri": "skill://s/SKILL.md" });
    let results = [
        registry.list_skills(&json!({})).unwrap(),
        registry.get_skill(&uri).unwrap(),
        registry.read_resource(&uri).unwrap().unwrap(),
        registry
            .read_directory(&json!({ "uri": "skill://s" }))
            .unwrap(),
    ];
    for result in results {
        assert_eq!(result["resultType"], "complete");
        assert_eq!(result["ttlMs"], 0);
        assert_eq!(result["cacheScope"], "private");
    }
}

// ---------------------------------------------------------------------------
// Pagination
// ---------------------------------------------------------------------------

fn uris(result: &Value, key: &str) -> Vec<String> {
    result[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["uri"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn skills_list_pages_with_opaque_cursors() {
    let names = ["a", "b", "c", "d", "e"];
    let mut registry = registry(names.iter().map(|n| minimal(n)).collect()).with_page_size(2);

    let first = registry.list_skills(&json!({})).unwrap();
    assert_eq!(
        uris(&first, "skills"),
        ["skill://a/SKILL.md", "skill://b/SKILL.md"]
    );
    let cursor = first["nextCursor"].as_str().unwrap().to_string();
    assert!(cursor.bytes().all(|b| b.is_ascii_hexdigit()));

    let second = registry.list_skills(&json!({ "cursor": cursor })).unwrap();
    assert_eq!(
        uris(&second, "skills"),
        ["skill://c/SKILL.md", "skill://d/SKILL.md"]
    );
    let cursor2 = second["nextCursor"].as_str().unwrap().to_string();

    // Changes between pages don't repeat or skip the remaining skills.
    registry.remove("d");
    registry.add(minimal("a-first")).unwrap();
    let third = registry.list_skills(&json!({ "cursor": cursor2 })).unwrap();
    assert_eq!(uris(&third, "skills"), ["skill://e/SKILL.md"]);
    assert!(third.get("nextCursor").is_none());

    // An exact page has no next cursor.
    let exact = registry.with_page_size(5).list_skills(&json!({})).unwrap();
    assert_eq!(uris(&exact, "skills").len(), 5);
    assert!(exact.get("nextCursor").is_none());
}

#[test]
fn invalid_cursors_are_rejected() {
    let registry = registry(vec![minimal("s")]);
    let skill_dir = json!({ "uri": "skill://s" });
    for cursor in ["", "zz", "abc", "ff", "2f73", "c3a9c3", "aé1b", "2e2e"] {
        let err = registry
            .list_skills(&json!({ "cursor": cursor }))
            .unwrap_err();
        assert_eq!(err, RequestError::InvalidCursor, "{cursor:?}");
        assert_eq!(err.code(), -32602);
    }
    for cursor in ["", "zz", "ff", "612f62"] {
        let mut params = skill_dir.clone();
        params["cursor"] = json!(cursor);
        assert_eq!(
            registry.read_directory(&params).unwrap_err(),
            RequestError::InvalidCursor,
            "{cursor:?}"
        );
    }
}

#[test]
fn directory_reads_page_too() {
    let md = skill_md("s");
    let names: Vec<String> = (0..5).map(|i| format!("refs/{i}.md")).collect();
    let mut files: Vec<(&str, &str)> = vec![("SKILL.md", &md)];
    files.extend(names.iter().map(|n| (n.as_str(), "x")));
    let registry = registry(vec![build("s", &files).unwrap()]).with_page_size(2);

    let mut seen = Vec::new();
    let mut params = json!({ "uri": "skill://s/refs" });
    loop {
        let page = registry.read_directory(&params).unwrap();
        seen.extend(uris(&page, "resources"));
        match page.get("nextCursor") {
            Some(cursor) => params["cursor"] = cursor.clone(),
            None => break,
        }
    }
    let expected: Vec<String> = (0..5).map(|i| format!("skill://s/refs/{i}.md")).collect();
    assert_eq!(seen, expected);
}

// ---------------------------------------------------------------------------
// Lint
// ---------------------------------------------------------------------------

fn tools() -> Vec<Value> {
    vec![
        json!({ "name": "get_pod", "inputSchema": { "type": "object", "properties": { "pod_name": {} } } }),
        json!({ "name": "update_deployment", "inputSchema": { "type": "object", "properties": {
            "strategy": { "type": "object", "properties": { "max_surge": {} } }
        } } }),
    ]
}

fn messages(issues: Vec<lint::Issue>) -> Vec<String> {
    issues.into_iter().map(|i| i.to_string()).collect()
}

#[test]
fn lint_flags_unknown_tools_only_in_inline_code() {
    let body = "Use `get_pod` with `pod_name`, then `update_deployment` with `max_surge`.\n\
                Not tools: `CrashLoopBackOff`, `job-name=x`, `previous: true`, `v1`, `snake_`.\n\
                A typo: `get_pods`. A ``double `get_pod` span`` and `get_podz`.\n\
                ```\nget_nothing and `fenced_code`\n```\n\
                Plain get_unknown text isn't a mention.\n";
    let skill = build("s", &[("SKILL.md", &format!("{}{body}", skill_md("s")))]).unwrap();
    assert_eq!(
        messages(lint::tool_mentions(&skill, &tools())),
        [
            "SKILL.md: `get_pods` is not a tool or a tool argument",
            "SKILL.md: `get_podz` is not a tool or a tool argument",
        ]
    );
    let mentioned = lint::mentioned_identifiers(&skill);
    assert!(mentioned.contains("update_deployment") && mentioned.contains("pod_name"));
    assert!(!mentioned.contains("fenced_code"));
}

#[test]
fn lint_resolves_references_against_the_skill_root() {
    let body = "See [crashes](references/crashes.md), [the folder](references/), \
                [an anchor](#report), [a site](https://example.com/x.md) and \
                [a section](references/crashes.md#oom).\n\
                Missing: [gone](references/gone.md), [up](../other/SKILL.md), [abs](/etc/x.md).\n\
                Also `references/nope.md`, but not `values.yaml` or `kubectl logs`.\n\
                [def]: references/also-gone.md\n\
                ```\n[fenced](missing.md)\n```\n";
    let skill = build(
        "s",
        &[
            ("SKILL.md", &format!("{}{body}", skill_md("s"))),
            ("references/crashes.md", "See `references/crashes.md`.\n"),
        ],
    )
    .unwrap();
    assert_eq!(
        messages(lint::references(&skill)),
        [
            "SKILL.md: reference 'references/gone.md': 'references/gone.md' isn't a file or directory of the skill",
            "SKILL.md: reference '../other/SKILL.md': it leaves the skill's directory",
            "SKILL.md: reference '/etc/x.md': absolute paths don't resolve inside the skill",
            "SKILL.md: reference 'references/nope.md': 'references/nope.md' isn't a file or directory of the skill",
            "SKILL.md: reference 'references/also-gone.md': 'references/also-gone.md' isn't a file or directory of the skill",
        ]
    );
}

#[test]
fn lint_checks_host_limits_and_fields() {
    let md = format!(
        "---\nname: s\ndescription: d\nlicense: MIT\nx-extra: 1\n---\n{}",
        "line\n".repeat(lint::MAX_SKILL_MD_LINES)
    );
    let big = "x".repeat(lint::HOST_MAX_FILE_BYTES as usize + 1);
    let ok = "x".repeat(lint::HOST_MAX_FILE_BYTES as usize);
    let skill = build(
        "s",
        &[
            ("SKILL.md", &md),
            ("a.txt", &big),
            ("b.txt", &ok),
            ("c.txt", &ok),
            ("d.txt", &ok),
        ],
    )
    .unwrap();
    assert_eq!(
        messages(lint::host_limits(&skill)),
        [
            "a.txt: 100001 bytes, over the common host limit of 100000 per file".to_string(),
            format!(
                "SKILL.md: the skill is {} bytes, over the common host limit of 400000",
                skill.total_size()
            ),
            "SKILL.md: 506 lines; keep it under 500 and move detail into referenced files"
                .to_string(),
        ]
    );
    assert_eq!(
        messages(lint::frontmatter_fields(&skill)),
        ["SKILL.md: frontmatter field 'x-extra' isn't defined by the Agent Skills spec"]
    );
    assert!(lint::check(&minimal("s"), &tools()).is_empty());
}
