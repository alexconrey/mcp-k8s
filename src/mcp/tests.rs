use crate::permissions::{Action, ActionPermissions};

// ---------------------------------------------------------------------------
// handle_tool exit paths
// ---------------------------------------------------------------------------
//
// The three distinct exit paths in handle_tool():
//   1. Permission denied  → Some(Err)
//   2. Unknown tool       → None
//   3. Ok / error         → tested via the integration tests in tests/integration.rs
//
// Their telemetry is tested in telemetry/tests.rs
// (denied_call_records_decision_and_rule, unknown_tool_emits_nothing).

#[cfg(test)]
mod handle_tool_exit_paths {
    use http::{Request, Response};
    use kube::client::Body;
    use kube::Client;
    use tower_test::mock;

    use crate::permissions::ActionPermissions;
    use crate::K8sClient;

    fn mock_client_with_permissions(
        perms: ActionPermissions,
    ) -> (K8sClient, mock::Handle<Request<Body>, Response<Body>>) {
        let (svc, handle) = mock::pair::<Request<Body>, Response<Body>>();
        let client = Client::new(svc, "default");
        (K8sClient::new(client, vec![], perms), handle)
    }

    #[tokio::test]
    async fn unknown_tool_returns_none() {
        let (client, _h) = mock_client_with_permissions(ActionPermissions::default());
        let result =
            crate::mcp::handle_tool(&client, "not_a_real_tool", &serde_json::json!({})).await;
        assert!(result.is_none(), "unknown tool should return None");
    }

    #[tokio::test]
    async fn denied_tool_returns_error() {
        // disable_create=true, so create_deployment is denied
        let perms = ActionPermissions::new(true, false, false, vec![], true, true);
        let (client, _h) = mock_client_with_permissions(perms);
        let result =
            crate::mcp::handle_tool(&client, "create_deployment", &serde_json::json!({})).await;
        assert!(
            matches!(result, Some(Err(_))),
            "denied tool should return Some(Err)"
        );
    }
}

#[test]
fn tool_definitions_returns_all_tools() {
    let perms = ActionPermissions::default();
    let tools = super::definitions::tool_definitions(&perms);
    // Verify we have a large number of tools (should be 150+)
    assert!(
        tools.len() > 100,
        "expected 100+ tools, got {}",
        tools.len()
    );
    // Verify all tools have required fields
    for tool in &tools {
        assert!(tool["name"].is_string(), "tool missing name");
        assert!(tool["description"].is_string(), "tool missing description");
        assert!(tool["inputSchema"].is_object(), "tool missing inputSchema");
    }
}

#[test]
fn tool_names_are_unique() {
    let perms = ActionPermissions::default();
    let tools = super::definitions::tool_definitions(&perms);
    let mut names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    let total = names.len();
    names.sort();
    names.dedup();
    assert_eq!(names.len(), total, "duplicate tool names found");
}

#[test]
fn disabled_create_filters_create_tools() {
    let perms = ActionPermissions::new(true, false, false, vec![], true, true);
    let tools = super::definitions::tool_definitions(&perms);
    for tool in &tools {
        let name = tool["name"].as_str().unwrap();
        assert!(
            !name.starts_with("create_"),
            "create tool {} should be filtered",
            name
        );
        assert_ne!(name, "apply_manifest", "apply_manifest should be filtered");
    }
}

#[test]
fn disabled_delete_filters_delete_tools() {
    let perms = ActionPermissions::new(false, false, true, vec![], true, true);
    let tools = super::definitions::tool_definitions(&perms);
    for tool in &tools {
        let name = tool["name"].as_str().unwrap();
        assert!(
            !name.starts_with("delete_"),
            "delete tool {} should be filtered",
            name
        );
    }
}

#[test]
fn disabled_update_filters_update_tools() {
    let perms = ActionPermissions::new(false, true, false, vec![], true, true);
    let tools = super::definitions::tool_definitions(&perms);
    for tool in &tools {
        let name = tool["name"].as_str().unwrap();
        assert!(
            !name.starts_with("update_"),
            "update tool {} should be filtered",
            name
        );
        assert!(
            !name.starts_with("scale_"),
            "scale tool {} should be filtered",
            name
        );
        assert!(
            !name.starts_with("restart_"),
            "restart tool {} should be filtered",
            name
        );
        assert!(
            !name.starts_with("rollback_"),
            "rollback tool {} should be filtered",
            name
        );
    }
}

#[test]
fn read_only_mode_only_has_read_tools() {
    let perms = ActionPermissions::new(true, true, true, vec![], true, true);
    let tools = super::definitions::tool_definitions(&perms);
    // Should still have read tools
    assert!(!tools.is_empty(), "read-only mode should still have tools");
    for tool in &tools {
        let name = tool["name"].as_str().unwrap();
        let action = ActionPermissions::action_for_tool(name);
        assert_eq!(
            action,
            Action::Read,
            "tool {} should be read action, got {}",
            name,
            action
        );
    }
}

#[test]
fn per_resource_disable_filters_specific_tool() {
    let perms = ActionPermissions::new(
        false,
        false,
        false,
        vec!["deployment-delete".to_string()],
        true,
        true,
    );
    let tools = super::definitions::tool_definitions(&perms);
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(
        !names.contains(&"delete_deployment"),
        "delete_deployment should be filtered"
    );
    // Other delete tools should still be present
    assert!(
        names.contains(&"delete_pod"),
        "delete_pod should still be present"
    );
}

#[test]
fn all_tool_schemas_are_valid() {
    let perms = ActionPermissions::default();
    let tools = super::definitions::tool_definitions(&perms);
    for tool in &tools {
        let name = tool["name"].as_str().unwrap();
        let schema = &tool["inputSchema"];
        assert_eq!(
            schema["type"], "object",
            "tool {} schema type should be object",
            name
        );
        assert!(
            schema.get("properties").is_some(),
            "tool {} missing properties",
            name
        );
        assert_eq!(
            schema["additionalProperties"], false,
            "tool {} should have additionalProperties: false",
            name
        );
    }
}

#[test]
fn tool_count_matches_the_documentation() {
    // Keep in sync with README.md, CLAUDE.md and docs/src/tools/overview.md.
    // The documented count includes apply_manifest, which is off by default.
    let all = ActionPermissions::default().with_apply_manifest(true);
    let tools = super::definitions::tool_definitions(&all);
    assert_eq!(tools.len(), 210, "update the documented tool count");
    let default_tools = super::definitions::tool_definitions(&ActionPermissions::default());
    assert_eq!(default_tools.len(), 209);
    assert!(default_tools.iter().all(|t| t["name"] != "apply_manifest"));
}

#[test]
fn every_typed_write_tool_is_preferred_over_apply_manifest() {
    let tools = super::definitions::tool_definitions(&ActionPermissions::default());
    for tool in &tools {
        let name = tool["name"].as_str().unwrap();
        if name.starts_with("create_") || name.starts_with("update_") {
            let desc = tool["description"].as_str().unwrap();
            assert!(desc.contains("apply_manifest"), "{name}: {desc}");
        }
    }
}

#[test]
fn read_only_mode_excludes_exec_pod() {
    let perms = ActionPermissions::new(true, true, true, vec![], true, true);
    let tools = super::definitions::tool_definitions(&perms);
    assert!(tools.iter().all(|t| t["name"] != "exec_pod"));
    let tools = super::definitions::tool_definitions(&ActionPermissions::default());
    assert!(tools.iter().any(|t| t["name"] == "exec_pod"));
}

#[test]
fn typed_workload_tools_are_listed() {
    let tools = super::definitions::tool_definitions(&ActionPermissions::default());
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    for name in [
        "create_pod",
        "create_job",
        "create_job_from_cronjob",
        "create_cronjob",
        "update_cronjob",
        "create_deployment",
        "update_deployment",
        "create_statefulset",
        "update_statefulset",
        "create_daemonset",
        "update_daemonset",
        "create_service",
        "update_service",
        "create_ingress",
        "update_ingress",
    ] {
        assert_eq!(names.iter().filter(|n| **n == name).count(), 1, "{name}");
    }
}

#[test]
fn server_instructions_steer_to_typed_tools() {
    let text = super::SERVER_INSTRUCTIONS;
    assert!(text.contains("create_deployment") && text.contains("apply_manifest"));
    // apply_manifest bypasses the policy: agents must be told to use it only
    // on the user's explicit request, never as a workaround.
    assert!(text.contains("skips the workload policy"), "{text}");
    assert!(text.contains("get their confirmation first"), "{text}");
    assert!(
        text.contains("never use it to get around a rejection"),
        "{text}"
    );
}
