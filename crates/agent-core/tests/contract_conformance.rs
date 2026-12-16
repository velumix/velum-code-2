//! Contract conformance, registry, approval, cancellation, error, and fan-out
//! multiplexer tests for `agent-core`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use agent_core::conformance;
use agent_core::{
    AgentEvent, AgentProvider, ApprovalDecision, Attachment, MockAgentProvider, MockStep,
    MockTurnScript, MultiplexedItem, ProviderCapabilities, ProviderError, ProviderErrorCode,
    ProviderKind, ProviderRegistry, SessionConfig, SessionMultiplexer, StopReason, ToolCallId,
    UnifiedDiff, UserPrompt,
};
use futures::StreamExt;
use serde_json::json;

#[tokio::test]
async fn mock_provider_passes_full_contract_conformance_suite() {
    let provider = MockAgentProvider::new(ProviderKind::CodexCli);

    // 1. Lifecycle ordering (TurnStarted -> deltas -> UsageUpdated -> TurnCompleted)
    let events = conformance::assert_turn_lifecycle_ordering(
        &provider,
        PathBuf::from("."),
        UserPrompt::text("hello world"),
    )
    .await;
    assert!(events.iter().any(
        |e| matches!(e, AgentEvent::MessageDelta { text, .. } if text.contains("hello world"))
    ));

    // 2. Approval round-trip (ApproveOnce -> success = true)
    provider.enqueue_turn(MockTurnScript::new(vec![
        MockStep::ToolCall {
            call_id: Some(ToolCallId::from("call-write-1")),
            tool_name: "apply_patch".into(),
            arguments: json!({"path": "src/lib.rs"}),
            requires_approval: true,
            preview_diff: Some(UnifiedDiff {
                path: PathBuf::from("src/lib.rs"),
                patch: "@@ -1 +1 @@\n-old\n+new\n".into(),
            }),
            approved_output: json!({"applied": true}),
            denied_output: json!({"denied": true}),
        },
        MockStep::ArtifactUpdated {
            path: PathBuf::from("src/lib.rs"),
            summary: "Updated src/lib.rs".into(),
        },
    ]));
    let (cid, _) = conformance::assert_approval_roundtrip(
        &provider,
        PathBuf::from("."),
        UserPrompt::text("patch file"),
        ApprovalDecision::ApproveOnce,
        true,
    )
    .await;
    assert_eq!(cid.as_str(), "call-write-1");

    // 3. Approval round-trip (Deny -> success = false)
    provider.enqueue_turn(MockTurnScript::new(vec![MockStep::ToolCall {
        call_id: Some(ToolCallId::from("call-rm-1")),
        tool_name: "shell".into(),
        arguments: json!({"cmd": "rm -rf /tmp/foo"}),
        requires_approval: true,
        preview_diff: None,
        approved_output: json!({"exit_code": 0}),
        denied_output: json!({"denied": true}),
    }]));
    conformance::assert_approval_roundtrip(
        &provider,
        PathBuf::from("."),
        UserPrompt::text("run shell"),
        ApprovalDecision::Deny,
        false,
    )
    .await;

    // 4. Cancellation responsiveness (< 100 ms budget)
    provider.enqueue_turn(MockTurnScript::new(vec![
        MockStep::Delay(Duration::from_secs(10)),
        MockStep::MessageDelta("should never arrive".into()),
    ]));
    conformance::assert_cancellation_responsiveness(
        &provider,
        PathBuf::from("."),
        UserPrompt::text("slow turn"),
        Duration::from_millis(100),
    )
    .await;

    // 5. Session resume round-trip
    conformance::assert_session_resume(&provider, PathBuf::from(".")).await;
}

#[tokio::test]
async fn approve_for_session_bypasses_subsequent_gates_for_same_tool() {
    let provider = MockAgentProvider::new(ProviderKind::Antigravity);
    provider.enqueue_turn(MockTurnScript::new(vec![
        MockStep::ToolCall {
            call_id: Some(ToolCallId::from("c1")),
            tool_name: "run_tests".into(),
            arguments: json!({}),
            requires_approval: true,
            preview_diff: None,
            approved_output: json!({"ok": true}),
            denied_output: json!({}),
        },
        MockStep::ToolCall {
            call_id: Some(ToolCallId::from("c2")),
            tool_name: "run_tests".into(),
            arguments: json!({}),
            requires_approval: true,
            preview_diff: None,
            approved_output: json!({"ok": true}),
            denied_output: json!({}),
        },
    ]));

    let session = provider
        .open_session(SessionConfig::new("."), None)
        .await
        .unwrap();
    let mut stream = session
        .send_turn(UserPrompt::text("run twice"))
        .await
        .unwrap();

    let mut gate_count = 0usize;
    let mut completions = 0usize;
    while let Some(ev) = stream.next().await {
        match ev.unwrap() {
            AgentEvent::ToolCallRequested {
                call_id,
                requires_approval,
                ..
            } => {
                if requires_approval {
                    gate_count += 1;
                    session
                        .respond_approval(call_id, ApprovalDecision::ApproveForSession)
                        .await
                        .unwrap();
                }
            }
            AgentEvent::ToolCallCompleted { success, .. } => {
                assert!(success);
                completions += 1;
            }
            _ => {}
        }
    }
    assert_eq!(gate_count, 1, "second call should auto-approve for session");
    assert_eq!(completions, 2);
}

#[tokio::test]
async fn registry_lists_capabilities_and_runs_concurrent_health_checks() {
    let registry = ProviderRegistry::new();
    let muse = MockAgentProvider::new(ProviderKind::Muse);
    let agy = MockAgentProvider::new(ProviderKind::Antigravity);
    let codex = MockAgentProvider::new(ProviderKind::CodexCli);
    codex.set_health_error(Some(
        ProviderError::auth_failed("Codex login expired").with_provider(ProviderKind::CodexCli),
    ));

    registry.register(muse);
    registry.register(agy);
    registry.register(codex);

    let list = registry.list();
    assert_eq!(list.len(), 3);
    assert_eq!(list[0].kind, ProviderKind::Muse);
    assert_eq!(list[1].kind, ProviderKind::Antigravity);
    assert_eq!(list[2].kind, ProviderKind::CodexCli);
    assert!(
        registry
            .capabilities(ProviderKind::Muse)
            .unwrap()
            .supports_streaming_deltas
    );

    let checks = registry.health_check_all().await;
    assert_eq!(checks.len(), 3);
    assert!(
        checks
            .iter()
            .find(|h| h.kind == ProviderKind::Muse)
            .unwrap()
            .healthy
    );
    assert!(
        checks
            .iter()
            .find(|h| h.kind == ProviderKind::Antigravity)
            .unwrap()
            .healthy
    );
    let codex_health = checks
        .iter()
        .find(|h| h.kind == ProviderKind::CodexCli)
        .unwrap();
    assert!(!codex_health.healthy);
    assert_eq!(
        codex_health.error.as_ref().unwrap().code,
        ProviderErrorCode::AuthFailed
    );

    // Unregistered provider fails cleanly.
    registry.unregister(ProviderKind::CodexCli);
    let missing = registry
        .open_session(ProviderKind::CodexCli, SessionConfig::new("."), None)
        .await;
    assert!(missing.is_err());
}

#[tokio::test]
async fn session_multiplexer_fans_out_events_and_approvals_to_gpui_and_discord() {
    let provider = MockAgentProvider::new(ProviderKind::Muse);
    provider.enqueue_turn(MockTurnScript::new(vec![
        MockStep::MessageDelta("Checking repo…".into()),
        MockStep::ToolCall {
            call_id: Some(ToolCallId::from("call-mux-1")),
            tool_name: "git_commit".into(),
            arguments: json!({"message": "feat: add agent-core"}),
            requires_approval: true,
            preview_diff: None,
            approved_output: json!({"sha": "abc1234"}),
            denied_output: json!({}),
        },
        MockStep::MessageDelta("Done!".into()),
    ]));

    let session = provider
        .open_session(SessionConfig::new("."), None)
        .await
        .unwrap();
    let mux = Arc::new(SessionMultiplexer::new(session));

    // Attach two independent consumers: GPUI + Discord.
    let mut gpui_rx = mux.subscribe();
    let mut discord_rx = mux.subscribe();

    let prompt = UserPrompt::text("ship it").with_attachment(Attachment::Image {
        mime_type: "image/png".into(),
        bytes: Arc::from([0x89u8, b'P', b'N', b'G']),
    });
    let pump = mux.submit_turn("gpui", prompt).await.unwrap();

    // Discord consumer approves the pending tool call; GPUI observes both the
    // ApprovalResolved notice and ToolCallCompleted.
    let mux_for_discord = mux.clone();
    let discord_task = tokio::spawn(async move {
        let mut seen = Vec::new();
        while let Ok(item) = discord_rx.recv().await {
            if let MultiplexedItem::Event(AgentEvent::ToolCallRequested {
                call_id,
                requires_approval: true,
                ..
            }) = &item
            {
                mux_for_discord
                    .respond_approval("discord", call_id.clone(), ApprovalDecision::ApproveOnce)
                    .await
                    .unwrap();
            }
            let done = matches!(
                item,
                MultiplexedItem::Event(AgentEvent::TurnCompleted { .. })
            );
            seen.push(item);
            if done {
                break;
            }
        }
        seen
    });

    let mut gpui_seen = Vec::new();
    while let Ok(item) = gpui_rx.recv().await {
        let done = matches!(
            item,
            MultiplexedItem::Event(AgentEvent::TurnCompleted { .. })
        );
        gpui_seen.push(item);
        if done {
            break;
        }
    }
    pump.await.unwrap();
    let discord_seen = discord_task.await.unwrap();

    assert_eq!(gpui_seen.len(), discord_seen.len());
    assert!(gpui_seen.iter().any(|item| matches!(
        item,
        MultiplexedItem::ApprovalResolved {
            source,
            decision: ApprovalDecision::ApproveOnce,
            ..
        } if source == "discord"
    )));
    assert!(gpui_seen.iter().any(|item| matches!(
        item,
        MultiplexedItem::Event(AgentEvent::TurnCompleted {
            stop_reason: StopReason::EndTurn,
            ..
        })
    )));
}

#[tokio::test]
async fn recoverable_vs_fatal_errors_and_disabled_resume() {
    let provider =
        MockAgentProvider::new(ProviderKind::Muse).with_capabilities(ProviderCapabilities {
            supports_session_resume: false,
            ..ProviderCapabilities::full()
        });
    assert!(provider
        .open_session(SessionConfig::new("."), Some("old-id".into()))
        .await
        .is_err());

    provider.enqueue_turn(MockTurnScript::new(vec![
        MockStep::EventError {
            code: ProviderErrorCode::RateLimited,
            message: "retrying in 1s".into(),
            recoverable: true,
        },
        MockStep::MessageDelta("recovered".into()),
    ]));
    let session = provider
        .open_session(SessionConfig::new("."), None)
        .await
        .unwrap();
    let stream = session.send_turn(UserPrompt::text("retry")).await.unwrap();
    let events: Vec<AgentEvent> = stream.map(|r| r.unwrap()).collect().await;
    assert!(events.iter().any(|e| matches!(
        e,
        AgentEvent::Error {
            code: ProviderErrorCode::RateLimited,
            recoverable: true,
            ..
        }
    )));
    assert!(matches!(
        events.last(),
        Some(AgentEvent::TurnCompleted {
            stop_reason: StopReason::EndTurn,
            ..
        })
    ));

    // Fatal in-band error ends turn with ProviderFailure.
    provider.enqueue_turn(MockTurnScript::new(vec![
        MockStep::EventError {
            code: ProviderErrorCode::ProcessExited,
            message: "child died".into(),
            recoverable: false,
        },
        MockStep::MessageDelta("never reached".into()),
    ]));
    let stream2 = session.send_turn(UserPrompt::text("crash")).await.unwrap();
    let events2: Vec<AgentEvent> = stream2.map(|r| r.unwrap()).collect().await;
    assert!(matches!(
        events2.last(),
        Some(AgentEvent::TurnCompleted {
            stop_reason: StopReason::ProviderFailure,
            ..
        })
    ));
    assert!(!events2
        .iter()
        .any(|e| matches!(e, AgentEvent::MessageDelta { .. })));
}
