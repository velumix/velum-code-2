use super::*;
#[test]
fn warmup_reports_install_state_without_failing() {
    let report = warmup(Provider::Muse);
    assert_eq!(report.installed, Provider::Muse.resolve().is_some());
    if !report.installed {
        assert!(report.version.is_none());
    }
    if let Some(version) = report.version {
        assert!(!version.trim().is_empty());
    }
}
/// Verify a real timeout and cleanup, including the shim's descendants.
/// The fixture records only its own PIDs and actually sleeps past the
/// deadline; shell utilities that exit when stdin is redirected cannot
/// accidentally make this test pass.
#[cfg(windows)]
#[test]
fn cli_first_line_returns_output_and_enforces_timeout() {
    let shell = std::path::Path::new("cmd");
    assert_eq!(
        cli_first_line(shell, &["/C", "echo hello"], Duration::from_secs(10)).as_deref(),
        Some("hello")
    );
    let fixture = crate::child_process::tests::Fixture::new(&format!(
        "{}\nStart-Sleep -Seconds 60",
        crate::child_process::tests::SPAWN_DESCENDANT
    ));
    let before = Instant::now();
    assert!(cli_first_line(
        &fixture.script,
        &[fixture.pids.to_str().unwrap()],
        crate::child_process::tests::STARTUP_TIMEOUT
    )
    .is_none());
    assert!(
        before.elapsed() < crate::child_process::tests::STARTUP_TIMEOUT + Duration::from_secs(5)
    );
    let pids = fixture.recorded_pids();
    assert_eq!(
        pids.len(),
        2,
        "both the probe and its descendant must have started"
    );
    crate::child_process::tests::assert_stopped(&pids);
    assert!(cli_first_line(
        std::path::Path::new("velum-missing-binary-xyz"),
        &[],
        Duration::from_secs(5)
    )
    .is_none());
}
#[test]
fn catalogs_keep_model_specific_efforts_and_hide_hidden_models() {
    let result = parse_rpc_models(
        Provider::Codex,
        &json!({"data":[{"model":"one","displayName":"One","supportedReasoningEfforts":[{"reasoningEffort":"low"},{"reasoningEffort":"high"}]},{"model":"hidden","hidden":true}]}),
    );
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].efforts, vec!["low", "high"]);
    let muse = parse_rpc_models(
        Provider::Muse,
        &json!({"models":[{"modelId":"spark","variants":["high","max"]}]}),
    );
    assert_eq!(muse[0].efforts, vec!["high", "max"]);
    assert_eq!(muse[0].default_effort, "high");
}
#[test]
fn real_defaults_honor_configured_models_and_supported_efforts() {
    let models = parse_rpc_models(
        Provider::Codex,
        &json!({"data":[
            {"model":"fast","supportedReasoningEfforts":[{"reasoningEffort":"low"}],"defaultReasoningEffort":"low"},
            {"model":"deep","isDefault":true,"supportedReasoningEfforts":[{"reasoningEffort":"low"},{"reasoningEffort":"high"}],"defaultReasoningEffort":"high"},
            {"model":"basic","supportedReasoningEfforts":[]}
        ]}),
    );
    assert_eq!(
        resolve_defaults(&models, RunOptions::default()),
        RunOptions {
            model: "deep".into(),
            reasoning: "high".into()
        }
    );
    assert_eq!(
        resolve_defaults(
            &models,
            RunOptions {
                model: "fast".into(),
                reasoning: "max".into()
            }
        ),
        RunOptions {
            model: "fast".into(),
            reasoning: "low".into()
        }
    );
    assert_eq!(
        resolve_defaults(
            &models,
            RunOptions {
                model: "deep".into(),
                reasoning: "low".into()
            }
        )
        .reasoning,
        "low"
    );
    assert!(resolve_defaults(
        &models,
        RunOptions {
            model: "basic".into(),
            reasoning: "high".into()
        }
    )
    .reasoning
    .is_empty());
    let custom = RunOptions {
        model: "custom/model".into(),
        reasoning: "high".into(),
    };
    assert_eq!(resolve_defaults(&models, custom.clone()), custom);
    assert_eq!(
        resolve_defaults(&[], RunOptions::default()),
        RunOptions::default()
    );
}
#[test]
fn opencode_models_parse_and_reasoning_is_rejected() {
    let models = parse_opencode_models(
            Provider::OpenCode,
            "opencode/big-pickle\nopencode/claude-sonnet-4-5\n\nnot-a-model\nopencode/big-pickle\n--bad\n",
        );
    assert_eq!(models.len(), 2);
    assert_eq!(models[0].id, "opencode/big-pickle");
    assert!(models.iter().all(|m| m.efforts.is_empty()));
    assert!(RunOptions {
        model: "opencode/big-pickle".into(),
        reasoning: "high".into()
    }
    .validate(Provider::OpenCode)
    .is_err());
    assert!(RunOptions {
        model: "opencode/big-pickle".into(),
        reasoning: String::new()
    }
    .validate(Provider::OpenCode)
    .is_ok());
    let defaults = resolve_defaults(&models, RunOptions::default());
    assert_eq!(defaults.model, "opencode/big-pickle");
    assert!(defaults.reasoning.is_empty());
}
#[test]
fn mimo_models_strip_window_suffix_and_reject_reasoning() {
    // Real `mimo models` output (MiMo Code 0.1.18).
    let models = parse_opencode_models(
        Provider::MiMo,
        "xiaomi/mimo-v2.6-flash — window 1.05M, compacts at 944K
xiaomi/mimo-v2.6-pro — window 1.05M, compacts at 944K

",
    );
    assert_eq!(models.len(), 2);
    assert_eq!(models[0].id, "xiaomi/mimo-v2.6-flash");
    assert_eq!(models[1].description, "window 1.05M, compacts at 944K");
    assert!(RunOptions {
        model: "xiaomi/mimo-v2.6-pro".into(),
        reasoning: "high".into()
    }
    .validate(Provider::MiMo)
    .is_err());
}
#[test]
fn antigravity_groups_only_returned_effort_variants() {
    let models=parse_agy_models("Fetching available models...\ngemini-test-high   Gemini Test (High)\ngemini-test-xhigh   Gemini Test (XHigh)\ngemini-test-medium   Gemini Test (Medium)\nclaude-test   Claude Test (Thinking)\n");
    assert_eq!(models.len(), 2);
    assert_eq!(models[0].label, "Gemini Test");
    assert_eq!(models[0].efforts, vec!["medium", "high", "xhigh"]);
    assert!(models[1].efforts.is_empty());
    assert!(RunOptions {
        model: "gemini-test-high".into(),
        reasoning: "xhigh".into()
    }
    .validate(Provider::Antigravity)
    .is_ok());
}
#[test]
fn options_are_data_and_use_each_cli_flag() {
    let options = RunOptions {
        model: "provider/model-1".into(),
        reasoning: "high".into(),
    };
    assert!(options.validate(Provider::Muse).is_ok());
    assert_eq!(
        options.args(Provider::Codex),
        vec![
            "--model",
            "provider/model-1",
            "-c",
            "model_reasoning_effort='high'"
        ]
    );
    assert!(options
        .args(Provider::Muse)
        .contains(&"--reasoning-effort".into()));
    assert!(options
        .args(Provider::Antigravity)
        .contains(&"--effort".into()));
    for model in ["--yolo", "x\n--yolo", "x\";whoami", "x & whoami"] {
        assert!(RunOptions {
            model: model.into(),
            reasoning: String::new()
        }
        .validate(Provider::Muse)
        .is_err());
    }
    assert!(RunOptions {
        model: String::new(),
        reasoning: "ultra".into()
    }
    .validate(Provider::Antigravity)
    .is_err());
    assert!(RunOptions::default().args(Provider::Codex).is_empty());
}
#[test]
fn claude_models_and_effort_options_parse_cleanly() {
    let parsed = parse_claude_models(&json!({
        "models": [
            {"value": "default", "displayName": "Default (recommended)", "description": "Opus", "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"]},
            {"value": "sonnet", "displayName": "Sonnet", "description": "Sonnet", "supportedEffortLevels": ["low", "medium", "high"]},
            {"value": "--bad", "displayName": "Bad"}
        ]
    }));
    assert_eq!(parsed.len(), 2);
    assert!(parsed[0].is_default);
    assert_eq!(parsed[0].default_effort, "medium");
    assert_eq!(
        parsed[0].efforts,
        vec!["low", "medium", "high", "xhigh", "max"]
    );
    let opts = RunOptions {
        model: "sonnet".into(),
        reasoning: "xhigh".into(),
    };
    assert!(opts.validate(Provider::Claude).is_ok());
    assert_eq!(
        opts.args(Provider::Claude),
        vec!["--model", "sonnet", "--effort", "xhigh"]
    );
    assert!(RunOptions {
        model: String::new(),
        reasoning: "ultra".into()
    }
    .validate(Provider::Claude)
    .is_err());
}
