//! Local loopback HTTP/SSE harness verifying `MuseProvider` against the shared
//! `agent_core::conformance` suite (lifecycle, SSE chunking, approval callbacks,
//! `< 100 ms` stream cancellation, auth rejection, and session resume).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_core::conformance;
use agent_core::{
    AgentEvent, AgentProvider, ApprovalDecision, ProviderErrorCode, ToolCallId, UserPrompt,
};
use agent_provider_muse::{MuseConfig, MuseProvider};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

#[derive(Clone, Copy)]
enum ServerMode {
    Standard,
    ApprovalGate,
    SlowCancel,
}

async fn start_fake_muse_server(mode: ServerMode) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let pending: Arc<Mutex<HashMap<String, oneshot::Sender<String>>>> =
        Arc::new(Mutex::new(HashMap::new()));

    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let pending = pending.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 16 * 1024];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                let raw = String::from_utf8_lossy(&buf[..n]).to_string();
                let first_line = raw.lines().next().unwrap_or_default();
                let mut parts = first_line.split_whitespace();
                let method = parts.next().unwrap_or_default();
                let path = parts.next().unwrap_or_default();
                let body_str = raw.split("\r\n\r\n").nth(1).unwrap_or_default();

                if !raw.contains("Authorization: Bearer secret-token")
                    && !raw.contains("authorization: Bearer secret-token")
                {
                    let _ = socket
                        .write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n")
                        .await;
                    return;
                }

                if method == "GET" && path == "/health" {
                    let _ = socket
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                        .await;
                    return;
                }

                if method == "POST" && path == "/sessions" {
                    let body: serde_json::Value =
                        serde_json::from_str(body_str).unwrap_or_else(|_| json!({}));
                    let sid = body["resume_id"]
                        .as_str()
                        .unwrap_or("muse-session-1")
                        .to_owned();
                    let resp_body = json!({ "session_id": sid }).to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                        resp_body.len(),
                        resp_body
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                    return;
                }

                if method == "POST" && path.contains("/approvals/") {
                    let call_id = path.rsplit('/').next().unwrap_or_default().to_owned();
                    let body: serde_json::Value =
                        serde_json::from_str(body_str).unwrap_or_else(|_| json!({}));
                    let decision = body["decision"].as_str().unwrap_or("deny").to_owned();
                    if let Some(tx) = pending
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .remove(&call_id)
                    {
                        let _ = tx.send(decision);
                    }
                    let _ = socket
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                        .await;
                    return;
                }

                if method == "POST" && path.ends_with("/cancel") {
                    let _ = socket
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                        .await;
                    return;
                }

                if method == "POST" && path.ends_with("/turns") {
                    let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
                    if socket.write_all(headers.as_bytes()).await.is_err() {
                        return;
                    }
                    match mode {
                        ServerMode::Standard => {
                            let events = [
                                "event: planner_step\ndata: {\"summary\":\"Delegating to coder agent\"}\n\n",
                                "event: content_block_delta\ndata: {\"delta\":{\"type\":\"text_delta\",\"text\":\"Hello \"}}\n\n",
                                "event: content_block_delta\ndata: {\"delta\":{\"type\":\"text_delta\",\"text\":\"from Muse!\"}}\n\n",
                                "event: usage\ndata: {\"input_tokens\":55,\"output_tokens\":21}\n\n",
                                "event: message_stop\ndata: {\"stop_reason\":\"end_turn\"}\n\n",
                            ];
                            for ev in events {
                                let _ = socket.write_all(ev.as_bytes()).await;
                                let _ = socket.flush().await;
                            }
                        }
                        ServerMode::ApprovalGate => {
                            let (tx, rx) = oneshot::channel();
                            pending
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .insert("muse-call-1".to_owned(), tx);
                            let req_ev = "event: approval_required\ndata: {\"call_id\":\"muse-call-1\",\"tool_name\":\"deploy\",\"arguments\":{\"env\":\"staging\"}}\n\n";
                            let _ = socket.write_all(req_ev.as_bytes()).await;
                            let _ = socket.flush().await;

                            let decision = rx.await.unwrap_or_else(|_| "deny".into());
                            let ok = decision.starts_with("approve");
                            let done_ev = format!(
                                "event: tool_call_completed\ndata: {{\"call_id\":\"muse-call-1\",\"success\":{ok},\"output\":{{\"decision\":\"{decision}\"}}}}\n\n"
                            );
                            let _ = socket.write_all(done_ev.as_bytes()).await;
                            let _ = socket
                                .write_all(
                                    b"event: message_stop\ndata: {\"stop_reason\":\"end_turn\"}\n\n",
                                )
                                .await;
                            let _ = socket.flush().await;
                        }
                        ServerMode::SlowCancel => {
                            let _ = socket.write_all(b": keepalive\n\n").await;
                            let _ = socket.flush().await;
                            tokio::time::sleep(Duration::from_secs(10)).await;
                        }
                    }
                }
            });
        }
    });

    format!("http://{addr}")
}

#[tokio::test]
async fn muse_adapter_passes_lifecycle_and_resume_conformance() {
    let base = start_fake_muse_server(ServerMode::Standard).await;
    let provider = MuseProvider::new(MuseConfig::new(base).with_api_key("secret-token")).unwrap();
    let events = conformance::assert_turn_lifecycle_ordering(
        &provider,
        PathBuf::from("."),
        UserPrompt::text("hello muse"),
    )
    .await;
    assert!(events.iter().any(
        |e| matches!(e, AgentEvent::ReasoningDelta { text, .. } if text.contains("Delegating"))
    ));
    let text: String = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::MessageDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "Hello from Muse!");
    assert!(events.iter().any(|e| matches!(
        e,
        AgentEvent::UsageUpdated {
            input_tokens: 55,
            output_tokens: 21,
            ..
        }
    )));

    conformance::assert_session_resume(&provider, PathBuf::from(".")).await;
}

#[tokio::test]
async fn muse_adapter_passes_approval_and_deny_roundtrips() {
    let base = start_fake_muse_server(ServerMode::ApprovalGate).await;
    let provider = MuseProvider::new(MuseConfig::new(base).with_api_key("secret-token")).unwrap();

    let (cid, _) = conformance::assert_approval_roundtrip(
        &provider,
        PathBuf::from("."),
        UserPrompt::text("deploy"),
        ApprovalDecision::ApproveOnce,
        true,
    )
    .await;
    assert_eq!(cid, ToolCallId::from("muse-call-1"));

    conformance::assert_approval_roundtrip(
        &provider,
        PathBuf::from("."),
        UserPrompt::text("deploy deny"),
        ApprovalDecision::Deny,
        false,
    )
    .await;
}

#[tokio::test]
async fn muse_adapter_cancels_under_100ms_and_rejects_bad_auth() {
    let base = start_fake_muse_server(ServerMode::SlowCancel).await;
    let bad = MuseProvider::new(MuseConfig::new(&base).with_api_key("wrong")).unwrap();
    let err = bad.health_check().await.unwrap_err();
    assert_eq!(err.code, ProviderErrorCode::AuthFailed);

    let good = MuseProvider::new(MuseConfig::new(&base).with_api_key("secret-token")).unwrap();
    conformance::assert_cancellation_responsiveness(
        &good,
        PathBuf::from("."),
        UserPrompt::text("slow sse"),
        Duration::from_millis(100),
    )
    .await;
}
