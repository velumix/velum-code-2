//! Recorded-fixture and duplex JSON-RPC harness verifying `CodexCliProvider`
//! against `agent_core::conformance` (lifecycle, approval round-trips,
//! `< 100 ms` cancellation, session resume, and stderr exit diagnostics).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use agent_core::conformance;
use agent_core::{
    AgentEvent, AgentProvider, ApprovalDecision, ProviderError, ProviderErrorCode, SessionConfig,
    StopReason, ToolCallId, TurnId, UserPrompt,
};
use agent_provider_codex::protocol::CodexProtocolParser;
use agent_provider_codex::{CodexCliProvider, CodexTransport, CodexTransportFactory};
use async_trait::async_trait;
use futures::StreamExt;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

struct FakeCodexServer {
    mode: FakeMode,
}

#[derive(Clone, Copy)]
enum FakeMode {
    Standard,
    ApprovalGate,
    SlowCancel,
    CrashOnTurn,
}

#[async_trait]
impl CodexTransportFactory for FakeCodexServer {
    async fn health_check(&self) -> Result<(), ProviderError> {
        Ok(())
    }

    async fn spawn(&self, _config: &SessionConfig) -> Result<CodexTransport, ProviderError> {
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let (client_read, client_write) = tokio::io::split(client_io);
        let (server_read, mut server_write) = tokio::io::split(server_io);
        let (stderr_client, mut stderr_server) = tokio::io::duplex(4096);
        let mode = self.mode;

        tokio::spawn(async move {
            let mut lines = BufReader::new(server_read).lines();
            let mut thread_id = "11111111-1111-4111-8111-111111111111".to_owned();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(req) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                let method = req["method"].as_str().unwrap_or_default();
                let id = req.get("id").cloned();

                match method {
                    "initialize" => {
                        let resp = json!({"jsonrpc":"2.0","id":id,"result":{"userAgent":"fake-codex/0.178"}});
                        let _ = write_json(&mut server_write, &resp).await;
                    }
                    "initialized" => {}
                    "thread/start" => {
                        let resp =
                            json!({"jsonrpc":"2.0","id":id,"result":{"thread":{"id":thread_id}}});
                        let _ = write_json(&mut server_write, &resp).await;
                    }
                    "thread/resume" => {
                        if let Some(tid) = req["params"]["threadId"].as_str() {
                            thread_id = tid.to_owned();
                        }
                        let resp =
                            json!({"jsonrpc":"2.0","id":id,"result":{"thread":{"id":thread_id}}});
                        let _ = write_json(&mut server_write, &resp).await;
                    }
                    "turn/start" => {
                        let resp =
                            json!({"jsonrpc":"2.0","id":id,"result":{"turn":{"id":"turn-1"}}});
                        let _ = write_json(&mut server_write, &resp).await;

                        match mode {
                            FakeMode::Standard => {
                                let frames = vec![
                                    json!({"method":"item/reasoning/delta","params":{"delta":"Checking code…"}}),
                                    json!({"method":"item/agentMessage/delta","params":{"delta":"Hello from Codex!"}}),
                                    json!({"method":"thread/tokenUsage/updated","params":{"tokenUsage":{"total":{"inputTokens":42,"outputTokens":18}}}}),
                                    json!({"method":"turn/completed","params":{"turn":{"id":"turn-1","status":"completed"}}}),
                                ];
                                for frame in frames {
                                    let _ = write_json(&mut server_write, &frame).await;
                                }
                            }
                            FakeMode::ApprovalGate => {
                                // Emit item/started with proposed patch, then request approval.
                                let _ = write_json(
                                    &mut server_write,
                                    &json!({
                                        "method": "item/started",
                                        "params": {
                                            "item": {
                                                "id": "patch-1",
                                                "type": "fileChange",
                                                "changes": [{"path": "src/main.rs", "diff": "@@ -1 +1 @@\n-a\n+b\n"}]
                                            }
                                        }
                                    }),
                                )
                                .await;
                                let _ = write_json(
                                    &mut server_write,
                                    &json!({
                                        "id": 99,
                                        "method": "item/fileChange/requestApproval",
                                        "params": { "itemId": "patch-1" }
                                    }),
                                )
                                .await;
                                // Wait for client's JSON-RPC approval reply.
                                if let Ok(Some(reply_line)) = lines.next_line().await {
                                    let reply: Value = serde_json::from_str(&reply_line).unwrap();
                                    let decision =
                                        reply["result"]["decision"].as_str().unwrap_or("decline");
                                    let status = if decision == "accept" {
                                        "completed"
                                    } else {
                                        "declined"
                                    };
                                    let _ = write_json(
                                        &mut server_write,
                                        &json!({
                                            "method": "item/completed",
                                            "params": {
                                                "item": {
                                                    "id": "patch-1",
                                                    "type": "fileChange",
                                                    "status": status,
                                                    "changes": [{"path": "src/main.rs", "diff": "@@ -1 +1 @@\n-a\n+b\n"}]
                                                }
                                            }
                                        }),
                                    )
                                    .await;
                                    let _ = write_json(
                                        &mut server_write,
                                        &json!({"method":"turn/completed","params":{"turn":{"id":"turn-1","status":"completed"}}}),
                                    )
                                    .await;
                                }
                            }
                            FakeMode::SlowCancel => {
                                // Sit idle waiting for turn/interrupt without emitting completion.
                                tokio::time::sleep(Duration::from_secs(10)).await;
                            }
                            FakeMode::CrashOnTurn => {
                                let _ = stderr_server
                                    .write_all(b"fatal: simulated codex panic\n")
                                    .await;
                                let _ = stderr_server.flush().await;
                                break;
                            }
                        }
                    }
                    "turn/interrupt" => {
                        let _ = write_json(
                            &mut server_write,
                            &json!({"method":"turn/completed","params":{"turn":{"id":"turn-1","status":"interrupted"}}}),
                        )
                        .await;
                    }
                    _ => {}
                }
            }
        });

        Ok(CodexTransport {
            reader: Box::new(client_read),
            writer: Box::new(client_write),
            stderr: Some(Box::new(stderr_client)),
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
async fn codex_adapter_passes_lifecycle_and_resume_conformance() {
    let provider = CodexCliProvider::with_transport_factory(Arc::new(FakeCodexServer {
        mode: FakeMode::Standard,
    }));
    let events = conformance::assert_turn_lifecycle_ordering(
        &provider,
        PathBuf::from("."),
        UserPrompt::text("hi"),
    )
    .await;
    assert!(events
        .iter()
        .any(|e| matches!(e, AgentEvent::ReasoningDelta { .. })));
    assert!(events.iter().any(
        |e| matches!(e, AgentEvent::MessageDelta { text, .. } if text == "Hello from Codex!")
    ));
    assert!(events.iter().any(|e| matches!(
        e,
        AgentEvent::UsageUpdated {
            input_tokens: 42,
            output_tokens: 18,
            ..
        }
    )));

    conformance::assert_session_resume(&provider, PathBuf::from(".")).await;
}

#[tokio::test]
async fn codex_adapter_passes_approval_and_deny_roundtrips() {
    let provider = CodexCliProvider::with_transport_factory(Arc::new(FakeCodexServer {
        mode: FakeMode::ApprovalGate,
    }));
    let (cid, events) = conformance::assert_approval_roundtrip(
        &provider,
        PathBuf::from("."),
        UserPrompt::text("apply patch"),
        ApprovalDecision::ApproveOnce,
        true,
    )
    .await;
    assert_eq!(cid, ToolCallId::from("patch-1"));
    assert!(events
        .iter()
        .any(|e| matches!(e, AgentEvent::ArtifactUpdated { path, .. } if path == &PathBuf::from("src/main.rs"))));

    conformance::assert_approval_roundtrip(
        &provider,
        PathBuf::from("."),
        UserPrompt::text("deny patch"),
        ApprovalDecision::Deny,
        false,
    )
    .await;
}

#[tokio::test]
async fn codex_adapter_cancels_under_100ms() {
    let provider = CodexCliProvider::with_transport_factory(Arc::new(FakeCodexServer {
        mode: FakeMode::SlowCancel,
    }));
    conformance::assert_cancellation_responsiveness(
        &provider,
        PathBuf::from("."),
        UserPrompt::text("wait forever"),
        Duration::from_millis(100),
    )
    .await;
}

#[tokio::test]
async fn codex_adapter_surfaces_stderr_diagnostics_on_process_exit() {
    let provider = CodexCliProvider::with_transport_factory(Arc::new(FakeCodexServer {
        mode: FakeMode::CrashOnTurn,
    }));
    let session = provider
        .open_session(SessionConfig::new("."), None)
        .await
        .unwrap();
    let mut stream = session.send_turn(UserPrompt::text("boom")).await.unwrap();
    let mut saw_err = None;
    while let Some(item) = stream.next().await {
        if let Err(err) = item {
            saw_err = Some(err);
            break;
        }
    }
    let err = saw_err.expect("crash should surface ProcessExited error");
    assert_eq!(err.code, ProviderErrorCode::ProcessExited);
    assert!(err
        .detail
        .as_deref()
        .unwrap_or("")
        .contains("simulated codex panic"));
}

#[test]
fn codex_exec_jsonl_parser_normalizes_recorded_frames() {
    let mut parser = CodexProtocolParser::new();
    let tid = TurnId::from("t-exec");
    let lines = [
        json!({"type":"item.updated","item":{"id":"m1","type":"agent_message","text":"Hel"}}),
        json!({"type":"item.updated","item":{"id":"m1","type":"agent_message","text":"Hello!"}}),
        json!({"type":"turn.completed","usage":{"input_tokens":100,"output_tokens":25}}),
    ];
    let mut out = Vec::new();
    for v in &lines {
        out.extend(parser.parse_notification(&tid, v));
    }
    assert!(matches!(&out[0], AgentEvent::MessageDelta { text, .. } if text == "Hel"));
    assert!(matches!(&out[1], AgentEvent::MessageDelta { text, .. } if text == "lo!"));
    assert!(matches!(
        &out[2],
        AgentEvent::UsageUpdated {
            input_tokens: 100,
            output_tokens: 25,
            ..
        }
    ));
    assert!(matches!(
        &out[3],
        AgentEvent::TurnCompleted {
            stop_reason: StopReason::EndTurn,
            ..
        }
    ));
}
