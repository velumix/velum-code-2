//! ACP duplex fixture harness verifying `AntigravityProvider` against the shared
//! `agent_core::conformance` suite (lifecycle, artifact/diff normalization,
//! permission round-trips, session resume, and `< 100 ms` cancellation).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use agent_core::conformance;
use agent_core::{
    AgentEvent, ApprovalDecision, ProviderError, SessionConfig, ToolCallId, UserPrompt,
};
use agent_provider_antigravity::{
    AntigravityProvider, AntigravityTransport, AntigravityTransportFactory,
};
use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

struct FakeAcpDaemon {
    mode: AcpMode,
}

#[derive(Clone, Copy)]
enum AcpMode {
    Standard,
    PermissionGate,
    SlowCancel,
}

#[async_trait]
impl AntigravityTransportFactory for FakeAcpDaemon {
    async fn health_check(&self) -> Result<(), ProviderError> {
        Ok(())
    }

    async fn connect(
        &self,
        _config: &SessionConfig,
    ) -> Result<AntigravityTransport, ProviderError> {
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let (client_read, client_write) = tokio::io::split(client_io);
        let (server_read, mut server_write) = tokio::io::split(server_io);
        let mode = self.mode;

        tokio::spawn(async move {
            let mut lines = BufReader::new(server_read).lines();
            let mut session_id = "agy-session-1".to_owned();

            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(req) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                let method = req["method"].as_str().unwrap_or_default();
                let id = req.get("id").cloned();

                match method {
                    "initialize" => {
                        let _ = write_json(
                            &mut server_write,
                            &json!({"jsonrpc":"2.0","id":id,"result":{"protocolVersion":1}}),
                        )
                        .await;
                    }
                    "session/new" => {
                        let _ = write_json(
                            &mut server_write,
                            &json!({"jsonrpc":"2.0","id":id,"result":{"sessionId":session_id}}),
                        )
                        .await;
                    }
                    "session/load" => {
                        if let Some(sid) = req["params"]["sessionId"].as_str() {
                            session_id = sid.to_owned();
                        }
                        let _ = write_json(
                            &mut server_write,
                            &json!({"jsonrpc":"2.0","id":id,"result":{"sessionId":session_id}}),
                        )
                        .await;
                    }
                    "session/prompt" => match mode {
                        AcpMode::Standard => {
                            for frame in [
                                json!({"method":"session/update","params":{"update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"Planning edit…"}}}}),
                                json!({"method":"session/update","params":{"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Done via ACP!"}}}}),
                                json!({"method":"session/update","params":{"update":{"sessionUpdate":"artifact_updated","path":"docs/plan.md","summary":"Updated implementation plan"}}}),
                                json!({"method":"session/update","params":{"update":{"sessionUpdate":"usage_update","inputTokens":120,"outputTokens":45}}}),
                                json!({"jsonrpc":"2.0","id":id,"result":{"stopReason":"end_turn"}}),
                            ] {
                                let _ = write_json(&mut server_write, &frame).await;
                            }
                        }
                        AcpMode::PermissionGate => {
                            let _ = write_json(
                                &mut server_write,
                                &json!({
                                    "jsonrpc": "2.0",
                                    "id": 77,
                                    "method": "session/request_permission",
                                    "params": {
                                        "toolCall": {
                                            "toolCallId": "agy-edit-1",
                                            "title": "edit_file",
                                            "rawInput": { "path": "src/app.rs" },
                                            "content": [{
                                                "type": "diff",
                                                "path": "src/app.rs",
                                                "oldText": "fn old() {}",
                                                "newText": "fn new() {}"
                                            }]
                                        },
                                        "options": [
                                            {"optionId": "allow_once", "kind": "allow_once"},
                                            {"optionId": "allow_always", "kind": "allow_always"},
                                            {"optionId": "reject_once", "kind": "reject_once"}
                                        ]
                                    }
                                }),
                            )
                            .await;
                            if let Ok(Some(reply_line)) = lines.next_line().await {
                                let reply: Value = serde_json::from_str(&reply_line).unwrap();
                                let chosen = reply["result"]["outcome"]["optionId"]
                                    .as_str()
                                    .unwrap_or("reject_once");
                                let status = if chosen.starts_with("allow") {
                                    "completed"
                                } else {
                                    "denied"
                                };
                                let _ = write_json(
                                    &mut server_write,
                                    &json!({
                                        "method": "session/update",
                                        "params": {
                                            "update": {
                                                "sessionUpdate": "tool_call_update",
                                                "toolCallId": "agy-edit-1",
                                                "title": "edit_file",
                                                "status": status,
                                                "content": [{
                                                    "type": "diff",
                                                    "path": "src/app.rs",
                                                    "oldText": "fn old() {}",
                                                    "newText": "fn new() {}"
                                                }]
                                            }
                                        }
                                    }),
                                )
                                .await;
                                let _ = write_json(
                                    &mut server_write,
                                    &json!({"jsonrpc":"2.0","id":id,"result":{"stopReason":"end_turn"}}),
                                )
                                .await;
                            }
                        }
                        AcpMode::SlowCancel => {
                            tokio::time::sleep(Duration::from_secs(10)).await;
                        }
                    },
                    "session/cancel" => {}
                    _ => {}
                }
            }
        });

        Ok(AntigravityTransport {
            reader: Box::new(client_read),
            writer: Box::new(client_write),
            child: None,
        })
    }
}

async fn write_json<W: AsyncWriteExt + Unpin>(w: &mut W, value: &Value) -> std::io::Result<()> {
    let mut bytes = serde_json::to_vec(value).unwrap();
    bytes.push(b'\n');
    w.write_all(&bytes).await?;
    w.flush().await
}

#[tokio::test]
async fn antigravity_adapter_passes_lifecycle_artifacts_and_resume() {
    let provider = AntigravityProvider::with_transport_factory(Arc::new(FakeAcpDaemon {
        mode: AcpMode::Standard,
    }));
    let events = conformance::assert_turn_lifecycle_ordering(
        &provider,
        PathBuf::from("."),
        UserPrompt::text("update plan"),
    )
    .await;
    assert!(events
        .iter()
        .any(|e| matches!(e, AgentEvent::ReasoningDelta { text, .. } if text == "Planning edit…")));
    assert!(events
        .iter()
        .any(|e| matches!(e, AgentEvent::MessageDelta { text, .. } if text == "Done via ACP!")));
    assert!(events
        .iter()
        .any(|e| matches!(e, AgentEvent::ArtifactUpdated { path, .. } if path == &PathBuf::from("docs/plan.md"))));
    assert!(events.iter().any(|e| matches!(
        e,
        AgentEvent::UsageUpdated {
            input_tokens: 120,
            output_tokens: 45,
            ..
        }
    )));

    conformance::assert_session_resume(&provider, PathBuf::from(".")).await;
}

#[tokio::test]
async fn antigravity_adapter_passes_permission_roundtrips() {
    let provider = AntigravityProvider::with_transport_factory(Arc::new(FakeAcpDaemon {
        mode: AcpMode::PermissionGate,
    }));
    let (cid, events) = conformance::assert_approval_roundtrip(
        &provider,
        PathBuf::from("."),
        UserPrompt::text("edit app"),
        ApprovalDecision::ApproveOnce,
        true,
    )
    .await;
    assert_eq!(cid, ToolCallId::from("agy-edit-1"));
    assert!(events.iter().any(|e| matches!(
        e,
        AgentEvent::ToolCallRequested {
            preview_diff: Some(diff),
            ..
        } if diff.path == std::path::Path::new("src/app.rs")
    )));
    assert!(events
        .iter()
        .any(|e| matches!(e, AgentEvent::ArtifactUpdated { path, .. } if path == std::path::Path::new("src/app.rs"))));

    conformance::assert_approval_roundtrip(
        &provider,
        PathBuf::from("."),
        UserPrompt::text("deny edit"),
        ApprovalDecision::Deny,
        false,
    )
    .await;
}

#[tokio::test]
async fn antigravity_adapter_cancels_under_100ms() {
    let provider = AntigravityProvider::with_transport_factory(Arc::new(FakeAcpDaemon {
        mode: AcpMode::SlowCancel,
    }));
    conformance::assert_cancellation_responsiveness(
        &provider,
        PathBuf::from("."),
        UserPrompt::text("slow"),
        Duration::from_millis(100),
    )
    .await;
}
