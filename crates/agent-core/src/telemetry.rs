//! Structured turn telemetry (`provider.kind`, `session.id`, `turn.id`, `ttft_ms`)
//! and graceful process/session teardown supervision (`SessionSupervisor`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::future::join_all;
use serde::{Deserialize, Serialize};

use crate::error::ProviderError;
use crate::multiplexer::SessionMultiplexer;
use crate::types::{ProviderErrorCode, ProviderKind, SessionId, StopReason, TurnId};

/// Structured telemetry recorded for one completed (or interrupted) turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnTelemetry {
    pub provider_kind: ProviderKind,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    /// Time to first streamed token (`MessageDelta` or `ReasoningDelta`) in ms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttft_ms: Option<u64>,
    pub total_duration_ms: u64,
    pub delta_count: u64,
    pub tool_calls: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<StopReason>,
}

/// Mutable per-turn metrics accumulator attached inside [`SessionMultiplexer`].
#[derive(Debug)]
pub(crate) struct TurnTelemetryTracker {
    provider_kind: ProviderKind,
    session_id: SessionId,
    turn_id: Option<TurnId>,
    started_at: Instant,
    ttft_ms: Option<u64>,
    delta_count: u64,
    tool_calls: u64,
    input_tokens: u64,
    output_tokens: u64,
    stop_reason: Option<StopReason>,
}

impl TurnTelemetryTracker {
    pub fn new(provider_kind: ProviderKind, session_id: SessionId) -> Self {
        Self {
            provider_kind,
            session_id,
            turn_id: None,
            started_at: Instant::now(),
            ttft_ms: None,
            delta_count: 0,
            tool_calls: 0,
            input_tokens: 0,
            output_tokens: 0,
            stop_reason: None,
        }
    }

    pub fn observe(&mut self, event: &crate::types::AgentEvent) {
        use crate::types::AgentEvent;
        match event {
            AgentEvent::TurnStarted { turn_id } => {
                self.turn_id = Some(turn_id.clone());
                tracing::info!(
                    provider.kind = self.provider_kind.as_str(),
                    session.id = %self.session_id,
                    turn.id = %turn_id,
                    "agent turn started"
                );
            }
            AgentEvent::ReasoningDelta { turn_id, .. }
            | AgentEvent::MessageDelta { turn_id, .. } => {
                if self.turn_id.is_none() {
                    self.turn_id = Some(turn_id.clone());
                }
                self.delta_count += 1;
                if self.ttft_ms.is_none() {
                    let ttft = self.started_at.elapsed().as_millis().min(u64::MAX as u128) as u64;
                    self.ttft_ms = Some(ttft);
                    tracing::info!(
                        provider.kind = self.provider_kind.as_str(),
                        session.id = %self.session_id,
                        turn.id = %turn_id,
                        ttft_ms = ttft,
                        "first token received"
                    );
                }
            }
            AgentEvent::ToolCallRequested { .. } => {
                self.tool_calls += 1;
            }
            AgentEvent::UsageUpdated {
                input_tokens,
                output_tokens,
                ..
            } => {
                self.input_tokens = *input_tokens;
                self.output_tokens = *output_tokens;
            }
            AgentEvent::TurnCompleted {
                turn_id,
                stop_reason,
            } => {
                self.turn_id = Some(turn_id.clone());
                self.stop_reason = Some(*stop_reason);
            }
            AgentEvent::Error {
                code,
                message,
                recoverable,
                ..
            } => {
                tracing::warn!(
                    provider.kind = self.provider_kind.as_str(),
                    session.id = %self.session_id,
                    error.code = %code,
                    recoverable = *recoverable,
                    message = %message,
                    "provider emitted error event"
                );
            }
            AgentEvent::ToolCallCompleted { .. } | AgentEvent::ArtifactUpdated { .. } => {}
        }
    }

    pub fn finish(self) -> TurnTelemetry {
        let total_duration_ms = self.started_at.elapsed().as_millis().min(u64::MAX as u128) as u64;
        let turn_id = self.turn_id.unwrap_or_else(|| TurnId::from("unknown"));
        tracing::info!(
            provider.kind = self.provider_kind.as_str(),
            session.id = %self.session_id,
            turn.id = %turn_id,
            ttft_ms = self.ttft_ms,
            total_duration_ms = total_duration_ms,
            delta_count = self.delta_count,
            tool_calls = self.tool_calls,
            input_tokens = self.input_tokens,
            output_tokens = self.output_tokens,
            stop_reason = ?self.stop_reason,
            "agent turn finished"
        );
        TurnTelemetry {
            provider_kind: self.provider_kind,
            session_id: self.session_id,
            turn_id,
            ttft_ms: self.ttft_ms,
            total_duration_ms,
            delta_count: self.delta_count,
            tool_calls: self.tool_calls,
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            stop_reason: self.stop_reason,
        }
    }
}

/// Converts a [`ProviderError`] into a concise, actionable fallback message for
/// GPUI banners and Discord notices when a CLI binary, daemon, or token fails.
pub fn user_facing_fallback(error: &ProviderError) -> String {
    let provider = error
        .provider
        .map(|p| p.default_display_name())
        .unwrap_or("The provider");
    match error.code {
        ProviderErrorCode::AuthFailed => format!(
            "{provider} authentication failed ({}). Sign in again or refresh credentials, then retry.",
            error.message
        ),
        ProviderErrorCode::ProcessExited => format!(
            "{provider} is unavailable or exited unexpectedly ({}). Verify the CLI is installed and switch providers if needed.",
            error.message
        ),
        ProviderErrorCode::RateLimited => format!(
            "{provider} rate limit reached ({}). Wait briefly or switch to another provider.",
            error.message
        ),
        ProviderErrorCode::Timeout => format!(
            "{provider} timed out ({}). Check network/daemon health and retry.",
            error.message
        ),
        ProviderErrorCode::TransportError => format!(
            "{provider} connection interrupted ({}). {}",
            error.message,
            if error.recoverable {
                "Retry the turn once connectivity recovers."
            } else {
                "Restart the provider daemon or choose another provider."
            }
        ),
        ProviderErrorCode::ProtocolMismatch => format!(
            "{provider} returned an incompatible protocol frame ({}). Update the provider CLI and retry.",
            error.message
        ),
    }
}

/// Tracks all active [`SessionMultiplexer`] handles across the application so
/// child processes, IPC sockets, and remote leases are cleanly closed on exit.
#[derive(Clone, Default)]
pub struct SessionSupervisor {
    sessions: Arc<Mutex<HashMap<SessionId, Arc<SessionMultiplexer>>>>,
}

impl SessionSupervisor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn track(&self, mux: Arc<SessionMultiplexer>) {
        self.sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(mux.id().clone(), mux);
    }

    pub fn untrack(&self, id: &SessionId) -> Option<Arc<SessionMultiplexer>> {
        self.sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(id)
    }

    pub fn active_count(&self) -> usize {
        self.sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .len()
    }

    /// Gracefully closes every tracked session in parallel within `per_session_timeout`.
    /// Returns the number of sessions closed.
    pub async fn shutdown_all(&self, per_session_timeout: Duration) -> usize {
        let all: Vec<Arc<SessionMultiplexer>> = self
            .sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .drain()
            .map(|(_, mux)| mux)
            .collect();
        let count = all.len();
        tracing::info!(
            session_count = count,
            "shutting down supervised agent sessions"
        );
        join_all(all.into_iter().map(|mux| async move {
            let sid = mux.id().clone();
            let kind = mux.provider_kind();
            match tokio::time::timeout(per_session_timeout, mux.close()).await {
                Ok(Ok(())) => {
                    tracing::debug!(provider.kind = kind.as_str(), session.id = %sid, "session closed cleanly");
                }
                Ok(Err(err)) => {
                    tracing::warn!(provider.kind = kind.as_str(), session.id = %sid, error = %err, "session close returned error");
                }
                Err(_) => {
                    tracing::warn!(provider.kind = kind.as_str(), session.id = %sid, "session close timed out");
                }
            }
        }))
        .await;
        count
    }
}
