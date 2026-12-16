//! Muse [`AgentProvider`] & [`AgentSession`] adapter over HTTPS / SSE with
//! bounded `mpsc::channel(256)` backpressure, multi-agent event normalization,
//! tool-approval REST callbacks, and cooperative turn cancellation.

pub mod sse;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_core::{
    AgentEvent, AgentEventStream, AgentProvider, AgentSession, ApprovalDecision,
    ProviderCapabilities, ProviderError, ProviderKind, SessionConfig, SessionId, StopReason,
    ToolCallId, TurnId, UserPrompt,
};
use async_trait::async_trait;
use futures::StreamExt;
use reqwest::Client;
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};

use crate::sse::{normalize_muse_sse, SseDecoder};

/// Bounded SSE backpressure channel capacity (design spec Section 4.1).
pub const SSE_CHANNEL_CAPACITY: usize = 256;

/// Configuration for [`MuseProvider`].
#[derive(Debug, Clone)]
pub struct MuseConfig {
    /// Base URL of the Muse API / local daemon (e.g. `https://api.muse.example` or `http://127.0.0.1:8080`).
    pub base_url: String,
    /// Optional explicit API token; falls back to `MUSE_API_KEY` env var when `None`.
    pub api_key: Option<String>,
    /// HTTP connect / control-call timeout.
    pub request_timeout: Duration,
}

impl MuseConfig {
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            api_key: None,
            request_timeout: Duration::from_secs(15),
        }
    }

    pub fn with_api_key(mut self, token: impl Into<String>) -> Self {
        self.api_key = Some(token.into());
        self
    }

    fn effective_api_key(&self) -> Option<String> {
        self.api_key
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                std::env::var("MUSE_API_KEY")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
    }
}

/// [`AgentProvider`] implementation backed by Muse's HTTP/SSE streaming API.
#[derive(Clone)]
pub struct MuseProvider {
    config: MuseConfig,
    client: Client,
}

impl MuseProvider {
    pub fn new(config: MuseConfig) -> Result<Self, ProviderError> {
        let client = Client::builder()
            .connect_timeout(config.request_timeout)
            .build()
            .map_err(|e| {
                ProviderError::transport(
                    format!("Could not construct Muse HTTP client: {e}"),
                    false,
                )
                .with_provider(ProviderKind::Muse)
            })?;
        Ok(Self { config, client })
    }

    fn auth_header(&self) -> Result<String, ProviderError> {
        let token = self.config.effective_api_key().ok_or_else(|| {
            ProviderError::auth_failed(
                "Missing Muse API token (configure MuseConfig::api_key or MUSE_API_KEY).",
            )
            .with_provider(ProviderKind::Muse)
        })?;
        Ok(format!("Bearer {token}"))
    }
}

#[async_trait]
impl AgentProvider for MuseProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Muse
    }

    fn display_name(&self) -> &str {
        "Muse"
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities::full()
    }

    async fn health_check(&self) -> Result<(), ProviderError> {
        let auth = self.auth_header()?;
        let url = format!("{}/health", self.config.base_url);
        let resp = self
            .client
            .get(&url)
            .header("Authorization", auth)
            .timeout(self.config.request_timeout)
            .send()
            .await
            .map_err(|e| {
                ProviderError::transport(format!("Muse health check failed: {e}"), true)
                    .with_provider(ProviderKind::Muse)
            })?;
        classify_http_status(resp.status(), "health_check")
    }

    async fn open_session(
        &self,
        config: SessionConfig,
        resume_id: Option<SessionId>,
    ) -> Result<Box<dyn AgentSession>, ProviderError> {
        let auth = self.auth_header()?;
        let url = format!("{}/sessions", self.config.base_url);
        let resp = self
            .client
            .post(&url)
            .header("Authorization", &auth)
            .timeout(self.config.request_timeout)
            .json(&json!({
                "workspace_root": config.workspace_root.display().to_string(),
                "model": config.model,
                "system_prompt": config.system_prompt,
                "resume_id": resume_id.as_ref().map(SessionId::as_str),
            }))
            .send()
            .await
            .map_err(|e| {
                ProviderError::transport(format!("Could not open Muse session: {e}"), true)
                    .with_provider(ProviderKind::Muse)
            })?;
        classify_http_status(resp.status(), "open_session")?;
        let body: Value = resp.json().await.unwrap_or_else(|_| json!({}));
        let session_id = body["session_id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(SessionId::from)
            .or(resume_id)
            .unwrap_or_else(SessionId::generate);

        Ok(Box::new(MuseSession {
            session_id,
            base_url: self.config.base_url.clone(),
            auth,
            client: self.client.clone(),
            timeout: self.config.request_timeout,
            closed: Arc::new(AtomicBool::new(false)),
            active_cancels: Arc::new(Mutex::new(HashMap::new())),
        }))
    }
}

struct MuseSession {
    session_id: SessionId,
    base_url: String,
    auth: String,
    client: Client,
    timeout: Duration,
    closed: Arc<AtomicBool>,
    active_cancels: Arc<Mutex<HashMap<TurnId, watch::Sender<bool>>>>,
}

#[async_trait]
impl AgentSession for MuseSession {
    fn id(&self) -> &SessionId {
        &self.session_id
    }

    fn provider_kind(&self) -> ProviderKind {
        ProviderKind::Muse
    }

    async fn send_turn(&self, prompt: UserPrompt) -> Result<AgentEventStream, ProviderError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(ProviderError::process_exited("Muse session is closed.")
                .with_provider(ProviderKind::Muse));
        }
        let turn_id = TurnId::generate();
        let url = format!("{}/sessions/{}/turns", self.base_url, self.session_id);
        let resp = self
            .client
            .post(&url)
            .header("Authorization", &self.auth)
            .header("Accept", "text/event-stream")
            .json(&json!({
                "turn_id": turn_id.as_str(),
                "text": prompt.text,
            }))
            .send()
            .await
            .map_err(|e| {
                ProviderError::transport(format!("Muse turn request failed: {e}"), true)
                    .with_provider(ProviderKind::Muse)
            })?;
        classify_http_status(resp.status(), "send_turn")?;

        let (tx, rx) = mpsc::channel::<Result<AgentEvent, ProviderError>>(SSE_CHANNEL_CAPACITY);
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        self.active_cancels
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(turn_id.clone(), cancel_tx);

        let active_cancels = self.active_cancels.clone();
        let turn_id_pump = turn_id.clone();

        tokio::spawn(async move {
            let _ = tx
                .send(Ok(AgentEvent::TurnStarted {
                    turn_id: turn_id_pump.clone(),
                }))
                .await;

            let mut bytes_stream = resp.bytes_stream();
            let mut decoder = SseDecoder::new();
            let mut saw_terminal = false;

            loop {
                tokio::select! {
                    biased;
                    changed = cancel_rx.changed() => {
                        if changed.is_ok() && *cancel_rx.borrow() {
                            let _ = tx.send(Ok(AgentEvent::TurnCompleted {
                                turn_id: turn_id_pump.clone(),
                                stop_reason: StopReason::Cancelled,
                            })).await;
                            saw_terminal = true;
                            break;
                        }
                    }
                    next_chunk = bytes_stream.next() => {
                        match next_chunk {
                            Some(Ok(bytes)) => {
                                let text = String::from_utf8_lossy(&bytes);
                                for frame in decoder.push(&text) {
                                    for ev in normalize_muse_sse(&turn_id_pump, &frame) {
                                        if matches!(ev, AgentEvent::TurnCompleted { .. }) {
                                            saw_terminal = true;
                                        }
                                        if tx.send(Ok(ev)).await.is_err() {
                                            saw_terminal = true;
                                            break;
                                        }
                                    }
                                    if saw_terminal {
                                        break;
                                    }
                                }
                                if saw_terminal {
                                    break;
                                }
                            }
                            Some(Err(err)) => {
                                let _ = tx.send(Err(
                                    ProviderError::transport(format!("Muse SSE stream interrupted: {err}"), true)
                                        .with_provider(ProviderKind::Muse),
                                )).await;
                                saw_terminal = true;
                                break;
                            }
                            None => {
                                for frame in decoder.finish() {
                                    for ev in normalize_muse_sse(&turn_id_pump, &frame) {
                                        if matches!(ev, AgentEvent::TurnCompleted { .. }) {
                                            saw_terminal = true;
                                        }
                                        let _ = tx.send(Ok(ev)).await;
                                    }
                                }
                                break;
                            }
                        }
                    }
                }
            }

            if !saw_terminal {
                let _ = tx
                    .send(Ok(AgentEvent::TurnCompleted {
                        turn_id: turn_id_pump.clone(),
                        stop_reason: StopReason::EndTurn,
                    }))
                    .await;
            }
            active_cancels
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&turn_id_pump);
        });

        let stream = futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        })
        .boxed();
        Ok(stream)
    }

    async fn respond_approval(
        &self,
        call_id: ToolCallId,
        decision: ApprovalDecision,
    ) -> Result<(), ProviderError> {
        let url = format!(
            "{}/sessions/{}/approvals/{}",
            self.base_url, self.session_id, call_id
        );
        let decision_str = match decision {
            ApprovalDecision::ApproveOnce => "approve_once",
            ApprovalDecision::ApproveForSession => "approve_for_session",
            ApprovalDecision::Deny => "deny",
        };
        let resp = self
            .client
            .post(&url)
            .header("Authorization", &self.auth)
            .timeout(self.timeout)
            .json(&json!({ "decision": decision_str }))
            .send()
            .await
            .map_err(|e| {
                ProviderError::transport(format!("Muse approval callback failed: {e}"), true)
                    .with_provider(ProviderKind::Muse)
            })?;
        classify_http_status(resp.status(), "respond_approval")
    }

    async fn cancel_turn(&self, turn_id: &TurnId) -> Result<(), ProviderError> {
        let sender = self
            .active_cancels
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(turn_id)
            .cloned();
        if let Some(tx) = sender {
            let _ = tx.send(true);
        }
        // Best-effort remote cancel notification; stream abort already guarantees <100ms stop.
        let url = format!("{}/turns/{}/cancel", self.base_url, turn_id);
        let client = self.client.clone();
        let auth = self.auth.clone();
        let timeout = self.timeout;
        tokio::spawn(async move {
            let _ = client
                .post(&url)
                .header("Authorization", auth)
                .timeout(timeout)
                .send()
                .await;
        });
        Ok(())
    }

    async fn close(&self) -> Result<(), ProviderError> {
        self.closed.store(true, Ordering::SeqCst);
        let cancels: Vec<_> = self
            .active_cancels
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .drain()
            .map(|(_, tx)| tx)
            .collect();
        for tx in cancels {
            let _ = tx.send(true);
        }
        Ok(())
    }
}

fn classify_http_status(status: reqwest::StatusCode, op: &str) -> Result<(), ProviderError> {
    if status.is_success() {
        return Ok(());
    }
    let code = status.as_u16();
    let err = match code {
        401 | 403 => ProviderError::auth_failed(format!("Muse {op} rejected (HTTP {code}).")),
        429 => ProviderError::rate_limited(format!("Muse {op} rate limited (HTTP 429).")),
        408 | 504 => ProviderError::timeout(format!("Muse {op} timed out (HTTP {code}).")),
        500..=599 => {
            ProviderError::transport(format!("Muse {op} server error (HTTP {code})."), true)
        }
        _ => ProviderError::protocol_mismatch(format!("Muse {op} returned HTTP {code}.")),
    };
    Err(err.with_provider(ProviderKind::Muse))
}
