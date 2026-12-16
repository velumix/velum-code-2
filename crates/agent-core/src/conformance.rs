//! Shared async contract conformance suite parameterized over `&dyn AgentProvider`.
//!
//! Every future provider adapter (`agent-provider-codex`, `agent-provider-antigravity`,
//! `agent-provider-muse`) can run these assertions against either a live harness or
//! recorded fixture transport to guarantee uniform semantics across GPUI and Discord.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use futures::StreamExt;

use crate::provider::AgentProvider;
use crate::types::{
    AgentEvent, ApprovalDecision, SessionConfig, SessionId, StopReason, ToolCallId, TurnId,
    UserPrompt,
};

/// Verifies basic provider health, turn lifecycle ordering (`TurnStarted` first,
/// `TurnCompleted` last, consistent `turn_id`), and clean session teardown.
pub async fn assert_turn_lifecycle_ordering(
    provider: &dyn AgentProvider,
    workspace: PathBuf,
    prompt: UserPrompt,
) -> Vec<AgentEvent> {
    provider
        .health_check()
        .await
        .expect("provider health_check should succeed");
    let session = provider
        .open_session(SessionConfig::new(workspace), None)
        .await
        .expect("open_session should succeed");
    assert_eq!(session.provider_kind(), provider.kind());
    assert!(!session.id().as_str().is_empty());

    let mut stream = session
        .send_turn(prompt)
        .await
        .expect("send_turn should start a stream");
    let mut events = Vec::new();
    while let Some(item) = stream.next().await {
        events.push(item.expect("lifecycle turn should not emit stream error"));
    }

    assert!(
        events.len() >= 2,
        "turn must emit at least TurnStarted and TurnCompleted, got {events:?}"
    );
    let turn_id = match &events[0] {
        AgentEvent::TurnStarted { turn_id } => turn_id.clone(),
        other => panic!("first event must be TurnStarted, got {other:?}"),
    };
    match events.last().unwrap() {
        AgentEvent::TurnCompleted {
            turn_id: end_id,
            stop_reason,
        } => {
            assert_eq!(
                end_id, &turn_id,
                "TurnCompleted turn_id must match TurnStarted"
            );
            assert_eq!(*stop_reason, StopReason::EndTurn);
        }
        other => panic!("last event must be TurnCompleted, got {other:?}"),
    }
    for event in &events {
        if let Some(ev_turn) = event.turn_id() {
            assert_eq!(
                ev_turn, &turn_id,
                "every turn-scoped event must share turn_id"
            );
        }
    }

    session.close().await.expect("close should succeed");
    assert!(
        session
            .send_turn(UserPrompt::text("after close"))
            .await
            .is_err(),
        "sending a turn on a closed session must return Err"
    );
    events
}

/// Verifies that a provider requiring tool approval blocks until `respond_approval`
/// is invoked, then emits `ToolCallCompleted` with the expected success flag and
/// finishes cleanly.
pub async fn assert_approval_roundtrip(
    provider: &dyn AgentProvider,
    workspace: PathBuf,
    prompt: UserPrompt,
    decision: ApprovalDecision,
    expected_success: bool,
) -> (ToolCallId, Vec<AgentEvent>) {
    let session = provider
        .open_session(SessionConfig::new(workspace), None)
        .await
        .expect("open_session should succeed");
    let mut stream = session
        .send_turn(prompt)
        .await
        .expect("send_turn should succeed");

    let mut events = Vec::new();
    let mut approved_call: Option<ToolCallId> = None;

    while let Some(item) = stream.next().await {
        let ev = item.expect("approval turn should not emit stream error");
        if let AgentEvent::ToolCallRequested {
            call_id,
            requires_approval: true,
            ..
        } = &ev
        {
            approved_call = Some(call_id.clone());
            session
                .respond_approval(call_id.clone(), decision)
                .await
                .expect("respond_approval should succeed");
        }
        events.push(ev);
    }

    let call_id = approved_call.expect("turn must emit a ToolCallRequested requiring approval");
    let completed = events.iter().find_map(|ev| match ev {
        AgentEvent::ToolCallCompleted {
            call_id: cid,
            success,
            ..
        } if cid == &call_id => Some(*success),
        _ => None,
    });
    assert_eq!(
        completed,
        Some(expected_success),
        "ToolCallCompleted success flag must match decision {decision:?}"
    );
    assert!(matches!(
        events.last(),
        Some(AgentEvent::TurnCompleted {
            stop_reason: StopReason::EndTurn,
            ..
        })
    ));
    session.close().await.expect("close should succeed");
    (call_id, events)
}

/// Verifies that `cancel_turn` interrupts an in-flight turn within `max_latency`
/// (design target: `< 100 ms`) and concludes with `StopReason::Cancelled`.
pub async fn assert_cancellation_responsiveness(
    provider: &dyn AgentProvider,
    workspace: PathBuf,
    prompt: UserPrompt,
    max_latency: Duration,
) -> Duration {
    let session = provider
        .open_session(SessionConfig::new(workspace), None)
        .await
        .expect("open_session should succeed");
    let mut stream = session
        .send_turn(prompt)
        .await
        .expect("send_turn should succeed");

    let turn_id: TurnId = match stream
        .next()
        .await
        .expect("stream must yield TurnStarted")
        .expect("TurnStarted must be Ok")
    {
        AgentEvent::TurnStarted { turn_id } => turn_id,
        other => panic!("expected TurnStarted, got {other:?}"),
    };

    let cancel_started = Instant::now();
    session
        .cancel_turn(&turn_id)
        .await
        .expect("cancel_turn should succeed");

    let mut saw_cancelled = false;
    while let Some(item) = stream.next().await {
        if let Ok(AgentEvent::TurnCompleted {
            stop_reason: StopReason::Cancelled,
            ..
        }) = item
        {
            saw_cancelled = true;
            break;
        }
    }
    let elapsed = cancel_started.elapsed();
    assert!(
        saw_cancelled,
        "cancelled turn must emit StopReason::Cancelled"
    );
    assert!(
        elapsed <= max_latency,
        "cancellation took {elapsed:?}, exceeding budget {max_latency:?}"
    );
    session.close().await.expect("close should succeed");
    elapsed
}

/// Verifies that opening a session with `resume_id: Some(id)` preserves the
/// session identity when `capabilities().supports_session_resume` is true.
pub async fn assert_session_resume(provider: &dyn AgentProvider, workspace: PathBuf) {
    if !provider.capabilities().supports_session_resume {
        return;
    }
    let first = provider
        .open_session(SessionConfig::new(&workspace), None)
        .await
        .expect("initial open_session should succeed");
    let id: SessionId = first.id().clone();
    first.close().await.expect("close first session");

    let resumed = provider
        .open_session(SessionConfig::new(workspace), Some(id.clone()))
        .await
        .expect("resumed open_session should succeed");
    assert_eq!(resumed.id(), &id);
    resumed.close().await.expect("close resumed session");
}
