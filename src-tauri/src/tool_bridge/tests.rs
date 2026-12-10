use super::*;
#[test]
fn mimo_overlay_registers_only_the_stdio_adapter() {
    let overlay: Value =
        serde_json::from_str(&mimo_mcp_overlay(Path::new(r"C:/Velum/velum-code.exe"))).unwrap();
    let server = &overlay["mcp"][SERVER_NAME];
    assert_eq!(server["type"], "local");
    assert_eq!(
        server["command"],
        json!([r"C:/Velum/velum-code.exe", "--velum-tool-stdio"])
    );
    assert!(!overlay.to_string().contains(TOKEN_ENV));
}
#[test]
fn managed_registration_preserves_settings_backups_policy_and_other_servers() {
    let dir = std::env::temp_dir().join(format!("velum-mcp-config-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("settings.json");
    let exe = dir.join("velum-code.exe");
    let original = br#"{"theme":"dark","mcpServers":{"existing":{"command":"test-server"}}}"#;
    std::fs::write(&path, original).unwrap();
    update_provider_config(&path, &exe, false, true).unwrap();
    let backup = path.with_extension("json.before-velum-tools");
    assert_eq!(std::fs::read(&backup).unwrap(), original);
    let mut config: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(config["theme"], "dark");
    assert_eq!(config["schema_version"], 1);
    assert_eq!(
        config["mcpServers"][SERVER_NAME]["env"][TOKEN_ENV],
        "${VELUM_TOOL_TOKEN:-}"
    );
    assert_eq!(config["mcpServers"]["existing"]["command"], "test-server");
    config["mcpServers"][SERVER_NAME]["enabled"] = json!(false);
    std::fs::write(&path, config.to_string()).unwrap();
    update_provider_config(&path, &dir.join("new/velum-code.exe"), false, true).unwrap();
    let updated: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(updated["mcpServers"][SERVER_NAME]["enabled"], false);
    update_provider_config(&path, &exe, true, true).unwrap();
    let removed: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert!(removed["mcpServers"].get(SERVER_NAME).is_none());
    assert_eq!(removed["mcpServers"]["existing"]["command"], "test-server");
    assert_eq!(std::fs::read(&backup).unwrap(), original);
    for invalid in [
        "not json".to_owned(),
        json!({"mcpServers":{"velum_code":{"command":"other.exe","args":["--velum-tool-stdio"]}}})
            .to_string(),
    ] {
        std::fs::write(&path, &invalid).unwrap();
        assert!(update_provider_config(&path, &exe, false, true).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), invalid);
    }
    std::fs::write(
        &path,
        r#"{"schema_version":1,"mcp_servers":{"existing":{"command":"test-server"}}}"#,
    )
    .unwrap();
    update_provider_config(&path, &exe, false, true).unwrap();
    let legacy: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert!(legacy.get("mcpServers").is_none());
    assert!(legacy["mcp_servers"][SERVER_NAME].is_object());
    let ambiguous = r#"{"schema_version":1,"mcpServers":{},"mcp_servers":{}}"#;
    std::fs::write(&path, ambiguous).unwrap();
    assert!(update_provider_config(&path, &exe, false, true).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), ambiguous);
    std::fs::remove_file(path).unwrap();
    std::fs::remove_file(backup).unwrap();
    std::fs::remove_dir(dir).unwrap();
}
#[test]
fn live_usage_reports_counts_without_finishing_or_overwriting_a_finished_turn() {
    for provider in [
        crate::providers::Provider::Muse,
        crate::providers::Provider::Codex,
        crate::providers::Provider::Claude,
        crate::providers::Provider::Antigravity,
    ] {
        let mut measured = Measurement::new(provider, 1000);
        assert!(measured.value().unwrap()["tokens_per_second"].is_null());
        let usage = crate::provider_usage::TurnUsage {
            output_tokens: Some(125),
            elapsed_ms: Some(2500),
            ..Default::default()
        };
        measured.observe_usage(usage.clone(), "provider fixture counters");
        assert_eq!(measured.counters, Some(usage));
        assert_eq!(measured.elapsed_ms, 2500);
        assert_eq!(measured.counter_source, "provider fixture counters");
        assert_eq!(measured.value().unwrap()["tokens_per_second"], 50.0);
        assert!(!measured.finished);
        measured.finished = true;
        let completed = measured.clone();
        measured.observe_usage(crate::provider_usage::TurnUsage::zero(), "late snapshot");
        assert_eq!(measured, completed);
    }
}
#[test]
fn measurement_rate_uses_reported_output_and_host_duration() {
    let mut m = Measurement::new(crate::providers::Provider::Muse, 1000);
    m.elapsed_ms = 2500;
    m.counters = Some(crate::provider_usage::TurnUsage {
        output_tokens: Some(125),
        ..Default::default()
    });
    assert_eq!(m.value().unwrap()["tokens_per_second"], 50.0);
    m.elapsed_ms = 0;
    assert!(m.value().unwrap()["tokens_per_second"].is_null());
    m.elapsed_ms = 1000;
    m.counters = None;
    assert!(m.value().unwrap()["tokens_per_second"].is_null());
}
#[test]
fn input_schema_rejects_extra_keys_and_invalid_types() {
    let schema = json!({"properties":{"path":{"type":"string"},"limit":{"type":"integer","minimum":1,"maximum":8}},"required":["path"]});
    assert!(validate_arguments(&json!({"path":"a","limit":4}), &schema).is_ok());
    for args in [
        json!({}),
        json!({"path":"a","shell":"bad"}),
        json!({"path":4}),
        json!({"path":"a","limit":100}),
    ] {
        assert!(validate_arguments(&args, &schema).is_err());
    }
}
#[test]
fn grants_are_scoped_to_the_turn_and_revocation_wins_over_yolo() {
    let current = Permissions::default();
    let scope = Scope {
        workspace: std::env::temp_dir().join("velum-permissions-project"),
        bot: None,
        shared_vault: true,
        permissions: current.clone(),
        revoked: AtomicBool::new(false),
        measurement: Arc::new(Mutex::new(Measurement::default())),
        started: Mutex::new(Instant::now()),
        searches: Mutex::new(HashMap::new()),
    };
    assert!(allowed(&scope, &current, "delete_file"));
    assert!(!allowed(&scope, &current, "native_input"));
    let disabled = Permissions {
        file_delete: false,
        ..current.clone()
    };
    assert!(!allowed(&scope, &disabled, "delete_file"));
    scope.revoked.store(true, Ordering::Relaxed);
    for name in [
        "inspect_file",
        "workspace_search",
        "delete_file",
        "vault_search",
        "git_status",
        "git_branches",
        "git_diff",
        "git_log",
        "turn_diagnostics",
        "native_windows",
    ] {
        assert!(!allowed(&scope, &current, name));
    }
}
#[test]
fn offline_mcp_handles_initialize_and_tools_list_gracefully() {
    let init_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {"protocolVersion": "2024-11-05"}
    });
    let res = handle_offline_mcp(&init_req, &json!(1));
    assert_eq!(res["result"]["serverInfo"]["name"], "velum_code");
    assert_eq!(res["result"]["protocolVersion"], "2024-11-05");

    let tools_req = json!({
        "jsonrpc": "2.0",
        "id": "req-2",
        "method": "tools/list"
    });
    let res = handle_offline_mcp(&tools_req, &json!("req-2"));
    assert_eq!(res["result"]["tools"], json!([]));

    let call_req = json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {"name": "git_status"}
    });
    let res = handle_offline_mcp(&call_req, &json!(3));
    assert_eq!(res["error"]["code"], -32000);
}
#[test]
fn context_matches_allowed_tools_for_project_and_profile_root() {
    let project = std::env::temp_dir().join("velum-context-project");
    let perms = Permissions::default();
    let ctx = context_for(&perms, Some(&project));
    let tools: Vec<&str> = ctx["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(tools.contains(&"inspect_file"));
    assert!(tools.contains(&"git_status"));
    assert!(tools.contains(&"context_pack"));
    assert!(tools.contains(&"turn_diagnostics"));
    assert!(tools.contains(&"vault_search"));
    assert_eq!(ctx["delete_file"], true);

    let no_vault = Permissions {
        vault_search: false,
        ..perms.clone()
    };
    let no_vault_ctx = context_for(&no_vault, Some(&project));
    let no_vault_tools: Vec<&str> = no_vault_ctx["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(!no_vault_tools.contains(&"vault_search"));

    #[cfg(windows)]
    {
        let home = crate::pty::home_dir();
        let home_ctx = context_for(&perms, Some(&home));
        let home_tools: Vec<&str> = home_ctx["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        for blocked in [
            "inspect_file",
            "workspace_search",
            "git_status",
            "git_branches",
            "git_diff",
            "git_log",
            "context_pack",
        ] {
            assert!(
                !home_tools.contains(&blocked),
                "{blocked} should not be advertised on profile root"
            );
        }
        assert!(home_tools.contains(&"turn_diagnostics"));
        assert!(home_tools.contains(&"vault_search"));
        assert_eq!(home_ctx["delete_file"], false);
    }
}

#[test]
fn colab_mcp_tools_respect_registration_permissions_and_max_length() {
    let project = std::env::temp_dir().join("velum-colab-perms-project");
    let current = Permissions::default();
    let scope = Scope {
        workspace: project.clone(),
        bot: None,
        shared_vault: true,
        permissions: current.clone(),
        revoked: AtomicBool::new(false),
        measurement: Arc::new(Mutex::new(Measurement::default())),
        started: Mutex::new(Instant::now()),
        searches: Mutex::new(HashMap::new()),
    };

    register_colab_handler(Arc::new(|name, _ws, args| {
        Ok(json!({
            "tool": name,
            "echo": args,
            "images": ["iVBORw0KGgo="]
        }))
    }));
    assert!(colab_available());
    assert!(allowed(&scope, &current, "colab_status"));
    assert!(allowed(&scope, &current, "colab_exec"));
    assert!(allowed(&scope, &current, "colab_upload_file"));
    assert!(allowed(&scope, &current, "colab_notebook_run_cell"));

    let disabled = Permissions {
        colab: false,
        ..current.clone()
    };
    assert!(!allowed(&scope, &disabled, "colab_status"));
    assert!(!allowed(&scope, &disabled, "colab_exec"));

    let defs = definitions(&scope, &current);
    let exec_def = defs
        .iter()
        .find(|d| d["name"] == "colab_exec")
        .expect("colab_exec definition");
    let big_code = "x = 1\n".repeat(4000); // 24 KiB (> 16 KiB default, < 64 KiB maxLength)
    assert!(validate_arguments(&json!({"code": big_code}), &exec_def["inputSchema"]).is_ok());

    let ctx = context_for(&current, Some(&project));
    assert_eq!(ctx["colab"], true);
    let ctx_tools: Vec<&str> = ctx["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(ctx_tools.contains(&"colab_exec"));
    assert!(ctx_tools.contains(&"colab_upload_file"));

    // Reset global slot so other tests observe clean state.
    *colab_handler_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
}
