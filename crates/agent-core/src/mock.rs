//! Deterministic [`MockAgentProvider`] for unit tests, contract conformance
//! verification, GPUI frame-rate benchmarks, and Discord bridge simulations.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot, watch};

use crate::error::ProviderError;
use crate::provider::{AgentEventStream, AgentProvider, AgentSession};
use crate::types::{
    AgentEvent, ApprovalDecision, ProviderCapabilities, ProviderErrorCode, ProviderKind,
    SessionConfig, SessionId, StopReason, ToolCallId, TurnId, UnifiedDiff, UserPrompt,
};

/// One scripted step emitted during a deterministic mock turn.
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum MockStep {
    ReasoningDelta(String),
    MessageDelta(String),
    Delay(Duration),
    /// Emits a `ToolCallRequested` (auto-executing immediately if `requires_approval`
    /// is false or the tool was previously granted `ApproveForSession`), then pauses
    /// until `respond_approval` or `cancel_turn` arrives.
    ToolCall {
        call_id: Option<ToolCallId>,
        tool_name: String,
        arguments: Value,
        requires_approval: bool,
        preview_diff: Option<UnifiedDiff>,
        approved_output: Value,
        denied_output: Value,
    },
    ArtifactUpdated {
        path: PathBuf,
        summary: String,
    },
    UsageUpdated {
        input_tokens: u64,
        output_tokens: u64,
    },
    /// Emits an in-band `AgentEvent::Error`. Non-recoverable errors terminate
    /// the turn with `StopReason::ProviderFailure`.
    EventError {
        code: ProviderErrorCode,
        message: String,
        recoverable: bool,
    },
    /// Emits a stream-level `Err(ProviderError)` and immediately closes the stream.
    StreamError(ProviderError),
}

/// Scripted sequence of events for a single turn.
#[derive(Debug, Clone)]
pub struct MockTurnScript {
    pub steps: Vec<MockStep>,
    pub stop_reason: StopReason,
}

impl MockTurnScript {
    pub fn new(steps: Vec<MockStep>) -> Self {
        Self {
            steps,
            stop_reason: StopReason::EndTurn,
        }
    }

    pub fn with_stop_reason(mut self, stop_reason: StopReason) -> Self {
        self.stop_reason = stop_reason;
        self
    }

    /// Standard scripted turn echoing a concise response with reasoning + usage.
    pub fn echo(prompt_text: &str) -> Self {
        Self::new(vec![
            MockStep::ReasoningDelta("Analyzing request…".into()),
            MockStep::MessageDelta("Echo: ".into()),
            MockStep::MessageDelta(prompt_text.to_owned()),
            MockStep::UsageUpdated {
                input_tokens: (prompt_text.len() as u64).max(1),
                output_tokens: 16,
            },
        ])
    }
}

struct MockProviderState {
    kind: ProviderKind,
    display_name: String,
    capabilities: ProviderCapabilities,
    health_error: Mutex<Option<ProviderError>>,
    scripts: Mutex<VecDeque<MockTurnScript>>,
    opened_sessions: Mutex<Vec<(SessionId, SessionConfig)>>,
    turn_counter: AtomicU64,
}

/// Deterministic, configurable [`AgentProvider`] implementation backed by
/// in-memory tokio channels.
#[derive(Clone)]
pub struct MockAgentProvider {
    state: Arc<MockProviderState>,
}

impl MockAgentProvider {
    pub fn new(kind: ProviderKind) -> Self {
        Self {
            state: Arc::new(MockProviderState {
                kind,
                display_name: format!("Mock {}", kind.default_display_name()),
                capabilities: ProviderCapabilities::full(),
                health_error: Mutex::new(None),
                scripts: Mutex::new(VecDeque::new()),
                opened_sessions: Mutex::new(Vec::new()),
                turn_counter: AtomicU64::new(0),
            }),
        }
    }

    pub fn with_display_name(self, name: impl Into<String>) -> Self {
        let mut inner = Arc::try_unwrap(self.state)
            .ok()
            .expect("builder methods must be called before cloning MockAgentProvider");
        inner.display_name = name.into();
        Self {
            state: Arc::new(inner),
        }
    }

    pub fn with_capabilities(self, capabilities: ProviderCapabilities) -> Self {
        let mut inner = Arc::try_unwrap(self.state)
            .ok()
            .expect("builder methods must be called before cloning MockAgentProvider");
        inner.capabilities = capabilities;
        Self {
            state: Arc::new(inner),
        }
    }

    /// Forces subsequent [`AgentProvider::health_check`] calls to fail with `err`,
    /// or clears the failure when `None`.
    pub fn set_health_error(&self, err: Option<ProviderError>) {
        *self
            .state
            .health_error
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = err;
    }

    /// Queues a scripted turn that will be consumed FIFO by the next `send_turn`.
    pub fn enqueue_turn(&self, script: MockTurnScript) {
        self.state
            .scripts
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push_back(script);
    }

    /// Returns all `(SessionId, SessionConfig)` pairs opened through this provider.
    pub fn opened_sessions(&self) -> Vec<(SessionId, SessionConfig)> {
        self.state
            .opened_sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }
}

#[async_trait]
impl AgentProvider for MockAgentProvider {
    fn kind(&self) -> ProviderKind {
        self.state.kind
    }

    fn display_name(&self) -> &str {
        &self.state.display_name
    }

    fn capabilities(&self) -> ProviderCapabilities {
        self.state.capabilities.clone()
    }

    async fn health_check(&self) -> Result<(), ProviderError> {
        let err = self
            .state
            .health_error
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        match err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    async fn open_session(
        &self,
        config: SessionConfig,
        resume_id: Option<SessionId>,
    ) -> Result<Box<dyn AgentSession>, ProviderError> {
        if resume_id.is_some() && !self.state.capabilities.supports_session_resume {
            return Err(ProviderError::protocol_mismatch(
                "This mock provider does not support session resume.",
            )
            .with_provider(self.state.kind));
        }
        let id = resume_id.unwrap_or_else(SessionId::generate);
        self.state
            .opened_sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push((id.clone(), config));
        Ok(Box::new(MockAgentSession {
            id,
            provider: self.state.clone(),
            closed: Arc::new(AtomicBool::new(false)),
            pending_approvals: Arc::new(Mutex::new(HashMap::new())),
            session_approved_tools: Arc::new(Mutex::new(HashSet::new())),
            active_cancels: Arc::new(Mutex::new(HashMap::new())),
        }))
    }
}

struct MockAgentSession {
    id: SessionId,
    provider: Arc<MockProviderState>,
    closed: Arc<AtomicBool>,
    pending_approvals: Arc<Mutex<HashMap<ToolCallId, oneshot::Sender<ApprovalDecision>>>>,
    session_approved_tools: Arc<Mutex<HashSet<String>>>,
    active_cancels: Arc<Mutex<HashMap<TurnId, watch::Sender<bool>>>>,
}

#[async_trait]
impl AgentSession for MockAgentSession {
    fn id(&self) -> &SessionId {
        &self.id
    }

    fn provider_kind(&self) -> ProviderKind {
        self.provider.kind
    }

    async fn send_turn(&self, prompt: UserPrompt) -> Result<AgentEventStream, ProviderError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(
                ProviderError::process_exited("Cannot submit a turn on a closed session.")
                    .with_provider(self.provider.kind),
            );
        }
        let seq = self.provider.turn_counter.fetch_add(1, Ordering::SeqCst) + 1;
        let turn_id = TurnId(format!("mock-turn-{seq}"));
        let script = self
            .provider
            .scripts
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pop_front()
            .unwrap_or_else(|| MockTurnScript::echo(&prompt.text));

        let (tx, rx) = mpsc::channel::<Result<AgentEvent, ProviderError>>(64);
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        self.active_cancels
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(turn_id.clone(), cancel_tx);

        let pending_approvals = self.pending_approvals.clone();
        let session_approved_tools = self.session_approved_tools.clone();
        let active_cancels = self.active_cancels.clone();
        let closed = self.closed.clone();
        let turn_id_for_task = turn_id.clone();

        tokio::spawn(async move {
            let _ = tx
                .send(Ok(AgentEvent::TurnStarted {
                    turn_id: turn_id_for_task.clone(),
                }))
                .await;

            let mut final_reason = Some(script.stop_reason);

            for step in script.steps {
                if *cancel_rx.borrow() || closed.load(Ordering::SeqCst) {
                    final_reason = Some(StopReason::Cancelled);
                    break;
                }
                match step {
                    MockStep::ReasoningDelta(text) => {
                        if tx
                            .send(Ok(AgentEvent::ReasoningDelta {
                                turn_id: turn_id_for_task.clone(),
                                text,
                            }))
                            .await
                            .is_err()
                        {
                            final_reason = None;
                            break;
                        }
                    }
                    MockStep::MessageDelta(text) => {
                        if tx
                            .send(Ok(AgentEvent::MessageDelta {
                                turn_id: turn_id_for_task.clone(),
                                text,
                            }))
                            .await
                            .is_err()
                        {
                            final_reason = None;
                            break;
                        }
                    }
                    MockStep::Delay(dur) => {
                        tokio::select! {
                            _ = tokio::time::sleep(dur) => {}
                            _ = cancel_rx.changed() => {
                                final_reason = Some(StopReason::Cancelled);
                                break;
                            }
                        }
                    }
                    MockStep::ToolCall {
                        call_id,
                        tool_name,
                        arguments,
                        requires_approval,
                        preview_diff,
                        approved_output,
                        denied_output,
                    } => {
                        let call_id = call_id.unwrap_or_else(ToolCallId::generate);
                        let already_approved = session_approved_tools
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .contains(&tool_name);
                        let needs_gate = requires_approval && !already_approved;

                        let approval_rx = if needs_gate {
                            let (atx, arx) = oneshot::channel();
                            pending_approvals
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .insert(call_id.clone(), atx);
                            Some(arx)
                        } else {
                            None
                        };

                        if tx
                            .send(Ok(AgentEvent::ToolCallRequested {
                                turn_id: turn_id_for_task.clone(),
                                call_id: call_id.clone(),
                                tool_name: tool_name.clone(),
                                arguments,
                                requires_approval: needs_gate,
                                preview_diff,
                            }))
                            .await
                            .is_err()
                        {
                            pending_approvals
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .remove(&call_id);
                            final_reason = None;
                            break;
                        }

                        let approved = if let Some(arx) = approval_rx {
                            tokio::select! {
                                res = arx => match res {
                                    Ok(ApprovalDecision::ApproveOnce) => true,
                                    Ok(ApprovalDecision::ApproveForSession) => {
                                        session_approved_tools
                                            .lock()
                                            .unwrap_or_else(|p| p.into_inner())
                                            .insert(tool_name.clone());
                                        true
                                    }
                                    Ok(ApprovalDecision::Deny) | Err(_) => false,
                                },
                                _ = cancel_rx.changed() => {
                                    pending_approvals
                                        .lock()
                                        .unwrap_or_else(|p| p.into_inner())
                                        .remove(&call_id);
                                    final_reason = Some(StopReason::Cancelled);
                                    break;
                                }
                            }
                        } else {
                            true
                        };

                        let output = if approved {
                            approved_output
                        } else if denied_output.is_null() {
                            json!({ "denied": true })
                        } else {
                            denied_output
                        };
                        if tx
                            .send(Ok(AgentEvent::ToolCallCompleted {
                                turn_id: turn_id_for_task.clone(),
                                call_id,
                                success: approved,
                                output,
                            }))
                            .await
                            .is_err()
                        {
                            final_reason = None;
                            break;
                        }
                    }
                    MockStep::ArtifactUpdated { path, summary } => {
                        if tx
                            .send(Ok(AgentEvent::ArtifactUpdated {
                                turn_id: turn_id_for_task.clone(),
                                path,
                                summary,
                            }))
                            .await
                            .is_err()
                        {
                            final_reason = None;
                            break;
                        }
                    }
                    MockStep::UsageUpdated {
                        input_tokens,
                        output_tokens,
                    } => {
                        if tx
                            .send(Ok(AgentEvent::UsageUpdated {
                                turn_id: turn_id_for_task.clone(),
                                input_tokens,
                                output_tokens,
                            }))
                            .await
                            .is_err()
                        {
                            final_reason = None;
                            break;
                        }
                    }
                    MockStep::EventError {
                        code,
                        message,
                        recoverable,
                    } => {
                        let _ = tx
                            .send(Ok(AgentEvent::Error {
                                turn_id: Some(turn_id_for_task.clone()),
                                code,
                                message,
                                recoverable,
                            }))
                            .await;
                        if !recoverable {
                            final_reason = Some(StopReason::ProviderFailure);
                            break;
                        }
                    }
                    MockStep::StreamError(err) => {
                        let _ = tx.send(Err(err)).await;
                        final_reason = None;
                        break;
                    }
                }
            }

            if let Some(stop_reason) = final_reason {
                let _ = tx
                    .send(Ok(AgentEvent::TurnCompleted {
                        turn_id: turn_id_for_task.clone(),
                        stop_reason,
                    }))
                    .await;
            }
            active_cancels
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&turn_id_for_task);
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
        let sender = self
            .pending_approvals
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&call_id);
        let Some(sender) = sender else {
            return Err(ProviderError::protocol_mismatch(format!(
                "No pending approval found for tool call `{call_id}`."
            ))
            .with_provider(self.provider.kind));
        };
        sender.send(decision).map_err(|_| {
            ProviderError::process_exited(format!(
                "Tool call `{call_id}` ended before approval could be delivered."
            ))
            .with_provider(self.provider.kind)
        })
    }

    async fn cancel_turn(&self, turn_id: &TurnId) -> Result<(), ProviderError> {
        let sender = self
            .active_cancels
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(turn_id)
            .cloned();
        if let Some(sender) = sender {
            let _ = sender.send(true);
        }
        Ok(())
    }

    async fn close(&self) -> Result<(), ProviderError> {
        self.closed.store(true, Ordering::SeqCst);
        let cancels: Vec<watch::Sender<bool>> = self
            .active_cancels
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .drain()
            .map(|(_, tx)| tx)
            .collect();
        for tx in cancels {
            let _ = tx.send(true);
        }
        self.pending_approvals
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
        Ok(())
    }
}
