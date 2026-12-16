//! Phase 5 chaos, TTFT telemetry, supervisor teardown, and graceful fallback tests.

use std::sync::Arc;
use std::time::Duration;

use agent_core::{
    user_facing_fallback, AgentProvider, MockAgentProvider, MockStep, MockTurnScript,
    MultiplexedItem, ProviderError, ProviderErrorCode, ProviderKind, SessionConfig,
    SessionMultiplexer, SessionSupervisor, StopReason, UserPrompt,
};

#[tokio::test]
async fn multiplexer_records_ttft_ms_and_turn_telemetry() {
    let provider = MockAgentProvider::new(ProviderKind::CodexCli);
    provider.enqueue_turn(MockTurnScript::new(vec![
        MockStep::Delay(Duration::from_millis(25)),
        MockStep::MessageDelta("First chunk ".into()),
        MockStep::MessageDelta("second chunk".into()),
        MockStep::UsageUpdated {
            input_tokens: 120,
            output_tokens: 34,
        },
    ]));

    let session = provider
        .open_session(SessionConfig::new("."), None)
        .await
        .unwrap();
    let mux = SessionMultiplexer::new(session);
    let pump = mux
        .submit_turn("gpui", UserPrompt::text("measure ttft"))
        .await
        .unwrap();
    pump.await.unwrap();

    let telemetry = mux
        .last_turn_telemetry()
        .expect("completed turn must populate TurnTelemetry");
    assert_eq!(telemetry.provider_kind, ProviderKind::CodexCli);
    assert_eq!(telemetry.delta_count, 2);
    assert_eq!(telemetry.input_tokens, 120);
    assert_eq!(telemetry.output_tokens, 34);
    assert_eq!(telemetry.stop_reason, Some(StopReason::EndTurn));
    assert!(
        telemetry.ttft_ms.unwrap() >= 20,
        "ttft_ms should reflect pre-first-token delay, got {:?}",
        telemetry.ttft_ms
    );
}

#[tokio::test]
async fn supervisor_closes_all_live_sessions_cleanly_on_shutdown() {
    let supervisor = SessionSupervisor::new();
    let p1 = MockAgentProvider::new(ProviderKind::CodexCli);
    let p2 = MockAgentProvider::new(ProviderKind::Antigravity);
    let p3 = MockAgentProvider::new(ProviderKind::Muse);

    let m1 = Arc::new(SessionMultiplexer::new(
        p1.open_session(SessionConfig::new("."), None)
            .await
            .unwrap(),
    ));
    let m2 = Arc::new(SessionMultiplexer::new(
        p2.open_session(SessionConfig::new("."), None)
            .await
            .unwrap(),
    ));
    let m3 = Arc::new(SessionMultiplexer::new(
        p3.open_session(SessionConfig::new("."), None)
            .await
            .unwrap(),
    ));

    supervisor.track(m1.clone());
    supervisor.track(m2.clone());
    supervisor.track(m3.clone());
    assert_eq!(supervisor.active_count(), 3);

    let closed = supervisor.shutdown_all(Duration::from_secs(2)).await;
    assert_eq!(closed, 3);
    assert_eq!(supervisor.active_count(), 0);

    // Every closed session must reject further turns cleanly.
    assert!(m1
        .submit_turn("gpui", UserPrompt::text("after"))
        .await
        .is_err());
    assert!(m2
        .submit_turn("gpui", UserPrompt::text("after"))
        .await
        .is_err());
    assert!(m3
        .submit_turn("gpui", UserPrompt::text("after"))
        .await
        .is_err());
}

#[tokio::test]
async fn chaos_abrupt_stream_disconnect_classifies_error_and_fallback_message() {
    let provider = MockAgentProvider::new(ProviderKind::Muse);
    provider.enqueue_turn(MockTurnScript::new(vec![
        MockStep::MessageDelta("partial ".into()),
        MockStep::StreamError(
            ProviderError::transport("SSE socket reset by peer", true)
                .with_provider(ProviderKind::Muse),
        ),
    ]));

    let session = provider
        .open_session(SessionConfig::new("."), None)
        .await
        .unwrap();
    let mux = SessionMultiplexer::new(session);
    let mut rx = mux.subscribe();
    let pump = mux
        .submit_turn("gpui", UserPrompt::text("flaky stream"))
        .await
        .unwrap();

    let mut seen_err = None;
    while let Ok(item) = rx.recv().await {
        if let MultiplexedItem::StreamError(err) = item {
            seen_err = Some(err);
            break;
        }
    }
    pump.await.unwrap();

    let err = seen_err.expect("must observe StreamError");
    assert_eq!(err.code, ProviderErrorCode::TransportError);
    assert!(err.recoverable);
    let msg = user_facing_fallback(&err);
    assert!(msg.contains("Muse"));
    assert!(msg.contains("Retry"));

    let missing_cli = ProviderError::process_exited("codex binary not found")
        .with_provider(ProviderKind::CodexCli);
    let cli_msg = user_facing_fallback(&missing_cli);
    assert!(cli_msg.contains("Codex CLI"));
    assert!(cli_msg.contains("switch providers"));
}
