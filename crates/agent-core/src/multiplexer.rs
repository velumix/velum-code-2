//! Session event fan-out multiplexer enabling GPUI and remote bridges (e.g.
//! Discord) to subscribe to the same live [`AgentSession`] event stream and
//! share prompt / approval / cancellation control.

use std::sync::{Arc, Mutex};

use futures::StreamExt;
use tokio::sync::broadcast;

use crate::error::ProviderError;
use crate::provider::AgentSession;
use crate::telemetry::{TurnTelemetry, TurnTelemetryTracker};
use crate::types::{
    AgentEvent, ApprovalDecision, ProviderKind, SessionId, ToolCallId, TurnId, UserPrompt,
};

/// Default bounded broadcast channel capacity for fan-out subscribers.
pub const DEFAULT_BROADCAST_CAPACITY: usize = 512;

/// One item fanned out to all subscribers of a [`SessionMultiplexer`].
#[derive(Debug, Clone, PartialEq)]
pub enum MultiplexedItem {
    /// A prompt submitted by any attached client (GPUI, Discord, CLI).
    PromptSubmitted {
        source: String,
        prompt: UserPrompt,
    },
    /// A canonical event emitted by the underlying [`AgentSession`].
    Event(AgentEvent),
    /// A stream-level transport/protocol error emitted by the turn stream.
    StreamError(ProviderError),
    /// An approval decision dispatched by any attached client.
    ApprovalResolved {
        source: String,
        call_id: ToolCallId,
        decision: ApprovalDecision,
    },
}

/// Wraps one [`AgentSession`] and fans out its turn events to any number of
/// subscribers via a bounded `tokio::sync::broadcast` channel, while recording
/// structured [`TurnTelemetry`] (`ttft_ms`, token counts, latency) per turn.
pub struct SessionMultiplexer {
    session: Arc<dyn AgentSession>,
    tx: broadcast::Sender<MultiplexedItem>,
    last_telemetry: Arc<Mutex<Option<TurnTelemetry>>>,
}

impl SessionMultiplexer {
    pub fn new(session: Box<dyn AgentSession>) -> Self {
        Self::with_capacity(session, DEFAULT_BROADCAST_CAPACITY)
    }

    pub fn with_capacity(session: Box<dyn AgentSession>, capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity.max(16));
        Self {
            session: Arc::from(session),
            tx,
            last_telemetry: Arc::new(Mutex::new(None)),
        }
    }

    /// Returns the most recently completed turn's structured telemetry snapshot.
    pub fn last_turn_telemetry(&self) -> Option<TurnTelemetry> {
        self.last_telemetry
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub fn id(&self) -> &SessionId {
        self.session.id()
    }

    pub fn provider_kind(&self) -> ProviderKind {
        self.session.provider_kind()
    }

    /// Subscribes an independent consumer (such as a GPUI view or Discord bridge).
    pub fn subscribe(&self) -> broadcast::Receiver<MultiplexedItem> {
        self.tx.subscribe()
    }

    /// Submits a prompt on the underlying session and spawns a background pump
    /// that broadcasts every [`AgentEvent`] to all current subscribers.
    ///
    /// Returns a join handle that resolves once the turn stream finishes.
    pub async fn submit_turn(
        &self,
        source: impl Into<String>,
        prompt: UserPrompt,
    ) -> Result<tokio::task::JoinHandle<()>, ProviderError> {
        let source = source.into();
        let mut stream = self.session.send_turn(prompt.clone()).await?;
        let _ = self.tx.send(MultiplexedItem::PromptSubmitted {
            source,
            prompt,
        });
        let tx = self.tx.clone();
        let last_telemetry = self.last_telemetry.clone();
        let mut tracker = TurnTelemetryTracker::new(self.provider_kind(), self.id().clone());
        let handle = tokio::spawn(async move {
            while let Some(item) = stream.next().await {
                let msg = match item {
                    Ok(event) => {
                        tracker.observe(&event);
                        MultiplexedItem::Event(event)
                    }
                    Err(err) => {
                        tracing::warn!(
                            error.code = %err.code,
                            recoverable = err.recoverable,
                            message = %err.message,
                            "turn stream returned transport error"
                        );
                        MultiplexedItem::StreamError(err)
                    }
                };
                if tx.send(msg).is_err() {
                    // No active subscribers; continue draining the stream cleanly
                    // so the underlying provider turn completes normally.
                }
            }
            let summary = tracker.finish();
            *last_telemetry.lock().unwrap_or_else(|p| p.into_inner()) = Some(summary);
        });
        Ok(handle)
    }

    /// Forwards an approval decision from any client (GPUI or Discord) and
    /// broadcasts an `ApprovalResolved` notification to sibling consumers.
    pub async fn respond_approval(
        &self,
        source: impl Into<String>,
        call_id: ToolCallId,
        decision: ApprovalDecision,
    ) -> Result<(), ProviderError> {
        self.session
            .respond_approval(call_id.clone(), decision)
            .await?;
        let _ = self.tx.send(MultiplexedItem::ApprovalResolved {
            source: source.into(),
            call_id,
            decision,
        });
        Ok(())
    }

    pub async fn cancel_turn(&self, turn_id: &TurnId) -> Result<(), ProviderError> {
        self.session.cancel_turn(turn_id).await
    }

    pub async fn close(&self) -> Result<(), ProviderError> {
        self.session.close().await
    }
}
