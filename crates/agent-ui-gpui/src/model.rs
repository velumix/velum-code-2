//! Reactive GPUI [`AgentSessionModel`] entity bridging async Tokio
//! [`SessionMultiplexer`] / [`AgentProvider`] streams onto GPUI's foreground
//! executor using a 16 ms frame-coalesced [`DeltaBatcher`].

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use agent_core::{
    AgentEvent, ApprovalDecision, MultiplexedItem, ProviderDescriptor, ProviderError,
    ProviderErrorCode, ProviderKind, ProviderRegistry, SessionConfig, SessionId,
    SessionMultiplexer, StopReason, ToolCallId, TurnId, UnifiedDiff, UserPrompt,
};
use gpui::{Context, EventEmitter, Task};
use serde_json::Value;
use tokio::sync::mpsc;

use crate::batcher::{
    parse_unified_diff_lines, BatchAction, DeltaBatcher, IncrementalMarkdown, StyledDiffLine,
    DEFAULT_COALESCE_INTERVAL,
};

/// Status of a rendered tool call card inside the conversation list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolCardStatus {
    Running,
    AwaitingApproval,
    SubmittingDecision,
    Completed { success: bool },
}

/// One virtualized item inside [`AgentSessionModel`]'s conversation list.
#[derive(Debug, Clone)]
pub enum ConversationItem {
    User {
        source: String,
        text: String,
    },
    Reasoning {
        turn_id: TurnId,
        text: String,
        collapsed: bool,
    },
    Assistant {
        turn_id: TurnId,
        markdown: IncrementalMarkdown,
        streaming: bool,
    },
    Tool {
        turn_id: TurnId,
        call_id: ToolCallId,
        tool_name: String,
        arguments: Value,
        preview_diff: Option<UnifiedDiff>,
        parsed_diff: Vec<StyledDiffLine>,
        status: ToolCardStatus,
        output: Option<Value>,
        resolved_by: Option<String>,
    },
    Artifact {
        turn_id: TurnId,
        path: PathBuf,
        summary: String,
    },
    Error {
        turn_id: Option<TurnId>,
        code: ProviderErrorCode,
        message: String,
        recoverable: bool,
    },
}

/// Session-level token telemetry and active turn status.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionTelemetry {
    pub active_turn: Option<TurnId>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub last_stop_reason: Option<StopReason>,
}

/// Runtime coalescing & flush latency telemetry for frame-budget diagnostics.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StreamPerformance {
    pub raw_deltas: u64,
    pub flushes: u64,
    pub max_flush_micros: u64,
}

/// Events emitted by [`AgentSessionModel`] so views can keep scroll/focus synced.
#[derive(Debug, Clone)]
pub enum SessionModelEvent {
    ItemsAppended(usize),
    ItemUpdated(usize),
    ItemsReset(usize),
    ApprovalRequested(ToolCallId),
    ProviderSwitched(ProviderKind),
    Error(ProviderError),
}

/// Retained GPUI entity owning the live state of one agent session.
pub struct AgentSessionModel {
    registry: ProviderRegistry,
    runtime: Option<tokio::runtime::Handle>,
    active_provider: ProviderKind,
    session_id: Option<SessionId>,
    multiplexer: Option<Arc<SessionMultiplexer>>,
    items: Vec<ConversationItem>,
    batcher: DeltaBatcher,
    telemetry: SessionTelemetry,
    perf: StreamPerformance,
    bridge_task: Option<Task<()>>,
    pump_abort: Option<tokio::task::AbortHandle>,
}

impl EventEmitter<SessionModelEvent> for AgentSessionModel {}

impl AgentSessionModel {
    /// Creates a new model bound to `registry` and an optional Tokio runtime handle.
    pub fn new(
        registry: ProviderRegistry,
        initial_provider: ProviderKind,
        runtime: Option<tokio::runtime::Handle>,
    ) -> Self {
        Self {
            registry,
            runtime,
            active_provider: initial_provider,
            session_id: None,
            multiplexer: None,
            items: Vec::new(),
            batcher: DeltaBatcher::new(DEFAULT_COALESCE_INTERVAL),
            telemetry: SessionTelemetry::default(),
            perf: StreamPerformance::default(),
            bridge_task: None,
            pump_abort: None,
        }
    }

    pub fn registry(&self) -> &ProviderRegistry {
        &self.registry
    }

    pub fn providers(&self) -> Vec<ProviderDescriptor> {
        self.registry.list()
    }

    pub fn active_provider(&self) -> ProviderKind {
        self.active_provider
    }

    pub fn session_id(&self) -> Option<&SessionId> {
        self.session_id.as_ref()
    }

    pub fn items(&self) -> &[ConversationItem] {
        &self.items
    }

    pub fn telemetry(&self) -> &SessionTelemetry {
        &self.telemetry
    }

    pub fn performance(&self) -> &StreamPerformance {
        &self.perf
    }

    pub fn is_busy(&self) -> bool {
        self.telemetry.active_turn.is_some()
    }

    /// Returns the first tool call currently awaiting user approval (for
    /// keyboard shortcuts `Cmd/Ctrl+Enter` and `Esc`).
    pub fn pending_approval_call_id(&self) -> Option<ToolCallId> {
        self.items.iter().find_map(|item| match item {
            ConversationItem::Tool {
                call_id,
                status: ToolCardStatus::AwaitingApproval,
                ..
            } => Some(call_id.clone()),
            _ => None,
        })
    }

    /// Toggles collapsed state of a reasoning block at `ix`.
    pub fn toggle_reasoning(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(ConversationItem::Reasoning { collapsed, .. }) = self.items.get_mut(ix) {
            *collapsed = !*collapsed;
            cx.emit(SessionModelEvent::ItemUpdated(ix));
            cx.notify();
        }
    }

    /// Opens (or switches to) a provider session on the Tokio runtime and starts
    /// the 16 ms frame-coalesced bridge task onto GPUI's foreground executor.
    pub fn open_provider(
        &mut self,
        kind: ProviderKind,
        config: SessionConfig,
        resume_id: Option<SessionId>,
        cx: &mut Context<Self>,
    ) {
        let Some(rt) = self.runtime.clone() else {
            cx.emit(SessionModelEvent::Error(
                ProviderError::transport("No Tokio runtime attached to AgentSessionModel.", false)
                    .with_provider(kind),
            ));
            return;
        };

        // Tear down any previous session pump cleanly.
        if let Some(abort) = self.pump_abort.take() {
            abort.abort();
        }
        self.bridge_task = None;
        self.active_provider = kind;
        self.multiplexer = None;
        self.session_id = None;
        self.telemetry.active_turn = None;
        self.items.clear();
        cx.emit(SessionModelEvent::ItemsReset(0));
        cx.emit(SessionModelEvent::ProviderSwitched(kind));
        cx.notify();

        let registry = self.registry.clone();
        let (ready_tx, ready_rx) = futures::channel::oneshot::channel();
        rt.spawn(async move {
            let res = registry
                .open_session(kind, config, resume_id)
                .await
                .map(|session| Arc::new(SessionMultiplexer::new(session)));
            let _ = ready_tx.send(res);
        });

        self.bridge_task = Some(cx.spawn(async move |this, cx| {
            let Ok(result) = ready_rx.await else {
                return;
            };
            match result {
                Ok(mux) => {
                    let mut rx = mux.subscribe();
                    let (ui_tx, mut ui_rx) = mpsc::channel::<MultiplexedItem>(256);
                    let pump = rt.spawn(async move {
                        while let Ok(item) = rx.recv().await {
                            if ui_tx.send(item).await.is_err() {
                                break;
                            }
                        }
                    });
                    let abort = pump.abort_handle();
                    let sid = mux.id().clone();
                    let _ = this.update(cx, |model, cx| {
                        model.session_id = Some(sid);
                        model.multiplexer = Some(mux);
                        model.pump_abort = Some(abort);
                        cx.notify();
                    });

                    // Frame-coalesced foreground drain loop: at most one cx.notify() per 16 ms
                    // during high-frequency delta streaming; immediate flush for discrete events.
                    loop {
                        let first = ui_rx.recv().await;
                        let Some(first_item) = first else {
                            break;
                        };
                        let mut needs_timer = false;
                        let _ = this.update(cx, |model, cx| {
                            needs_timer = model.ingest_multiplexed(first_item, cx);
                            // Drain any already-queued items synchronously without yielding.
                            while let Ok(item) = ui_rx.try_recv() {
                                if model.ingest_multiplexed(item, cx) {
                                    needs_timer = true;
                                }
                            }
                        });
                        if needs_timer {
                            cx.background_executor()
                                .timer(DEFAULT_COALESCE_INTERVAL)
                                .await;
                            let _ = this.update(cx, |model, cx| {
                                while let Ok(item) = ui_rx.try_recv() {
                                    let _ = model.ingest_multiplexed(item, cx);
                                }
                                model.flush_pending_deltas(cx);
                            });
                        }
                    }
                }
                Err(err) => {
                    let _ = this.update(cx, |model, cx| {
                        model.apply_event_pure(AgentEvent::Error {
                            turn_id: None,
                            code: err.code,
                            message: err.message.clone(),
                            recoverable: err.recoverable,
                        });
                        cx.emit(SessionModelEvent::Error(err));
                        cx.notify();
                    });
                }
            }
        }));
    }

    /// Submits a user prompt through the active [`SessionMultiplexer`].
    pub fn submit_prompt(&mut self, prompt: UserPrompt, cx: &mut Context<Self>) {
        let (Some(rt), Some(mux)) = (self.runtime.clone(), self.multiplexer.clone()) else {
            return;
        };
        let (err_tx, err_rx) = futures::channel::oneshot::channel();
        rt.spawn(async move {
            if let Err(err) = mux.submit_turn("gpui", prompt).await {
                let _ = err_tx.send(err);
            }
        });
        cx.spawn(async move |this, cx| {
            if let Ok(err) = err_rx.await {
                let _ = this.update(cx, |model, cx| {
                    model.apply_event_pure(AgentEvent::Error {
                        turn_id: None,
                        code: err.code,
                        message: err.message.clone(),
                        recoverable: err.recoverable,
                    });
                    cx.emit(SessionModelEvent::Error(err));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Sends an approval decision (`ApproveOnce`, `ApproveForSession`, `Deny`)
    /// back to the active session without blocking the UI thread.
    pub fn respond_approval(
        &mut self,
        call_id: ToolCallId,
        decision: ApprovalDecision,
        cx: &mut Context<Self>,
    ) {
        if let Some((ix, ConversationItem::Tool { status, .. })) = self
            .items
            .iter_mut()
            .enumerate()
            .find(|(_, item)| matches!(item, ConversationItem::Tool { call_id: cid, .. } if cid == &call_id))
        {
            *status = ToolCardStatus::SubmittingDecision;
            cx.emit(SessionModelEvent::ItemUpdated(ix));
            cx.notify();
        }
        let (Some(rt), Some(mux)) = (self.runtime.clone(), self.multiplexer.clone()) else {
            return;
        };
        rt.spawn(async move {
            let _ = mux.respond_approval("gpui", call_id, decision).await;
        });
    }

    /// Cancels the currently active turn, if any.
    pub fn cancel_active_turn(&mut self, cx: &mut Context<Self>) {
        let Some(turn_id) = self.telemetry.active_turn.clone() else {
            return;
        };
        let (Some(rt), Some(mux)) = (self.runtime.clone(), self.multiplexer.clone()) else {
            return;
        };
        rt.spawn(async move {
            let _ = mux.cancel_turn(&turn_id).await;
        });
        cx.notify();
    }

    /// Ingests one [`MultiplexedItem`] through the 16 ms [`DeltaBatcher`].
    /// Returns `true` when deltas remain buffered and need a timer flush.
    fn ingest_multiplexed(&mut self, item: MultiplexedItem, cx: &mut Context<Self>) -> bool {
        match item {
            MultiplexedItem::PromptSubmitted { source, prompt } => {
                self.flush_pending_deltas(cx);
                self.items.push(ConversationItem::User {
                    source,
                    text: prompt.text,
                });
                cx.emit(SessionModelEvent::ItemsAppended(1));
                cx.notify();
                false
            }
            MultiplexedItem::Event(event) => self.ingest_event_with_cx(event, cx),
            MultiplexedItem::StreamError(err) => {
                self.flush_pending_deltas(cx);
                self.apply_event_pure(AgentEvent::Error {
                    turn_id: self.telemetry.active_turn.clone(),
                    code: err.code,
                    message: err.message.clone(),
                    recoverable: err.recoverable,
                });
                cx.emit(SessionModelEvent::Error(err));
                cx.notify();
                false
            }
            MultiplexedItem::ApprovalResolved {
                source, call_id, ..
            } => {
                if let Some((
                    ix,
                    ConversationItem::Tool {
                        resolved_by,
                        status,
                        ..
                    },
                )) = self
                    .items
                    .iter_mut()
                    .enumerate()
                    .find(|(_, it)| matches!(it, ConversationItem::Tool { call_id: cid, .. } if cid == &call_id))
                {
                    *resolved_by = Some(source);
                    if *status == ToolCardStatus::AwaitingApproval {
                        *status = ToolCardStatus::SubmittingDecision;
                    }
                    cx.emit(SessionModelEvent::ItemUpdated(ix));
                    cx.notify();
                }
                false
            }
        }
    }

    fn ingest_event_with_cx(&mut self, event: AgentEvent, cx: &mut Context<Self>) -> bool {
        match self.batcher.push(event) {
            BatchAction::Buffered => true,
            BatchAction::FlushImmediate(events) => {
                let started = Instant::now();
                for ev in events {
                    let prev_len = self.items.len();
                    let approval_id = match &ev {
                        AgentEvent::ToolCallRequested {
                            call_id,
                            requires_approval: true,
                            ..
                        } => Some(call_id.clone()),
                        _ => None,
                    };
                    self.apply_event_pure(ev);
                    if self.items.len() > prev_len {
                        cx.emit(SessionModelEvent::ItemsAppended(
                            self.items.len() - prev_len,
                        ));
                    } else if !self.items.is_empty() {
                        cx.emit(SessionModelEvent::ItemUpdated(self.items.len() - 1));
                    }
                    if let Some(cid) = approval_id {
                        cx.emit(SessionModelEvent::ApprovalRequested(cid));
                    }
                }
                self.record_flush_stats(started.elapsed());
                cx.notify();
                self.batcher.has_pending()
            }
        }
    }

    /// Flushes staged deltas from [`DeltaBatcher`] into the trailing conversation
    /// item and notifies GPUI once.
    pub fn flush_pending_deltas(&mut self, cx: &mut Context<Self>) {
        let flushed = self.batcher.flush();
        if flushed.is_empty() {
            return;
        }
        let started = Instant::now();
        for ev in flushed {
            let prev_len = self.items.len();
            self.apply_event_pure(ev);
            if self.items.len() > prev_len {
                cx.emit(SessionModelEvent::ItemsAppended(
                    self.items.len() - prev_len,
                ));
            } else if !self.items.is_empty() {
                cx.emit(SessionModelEvent::ItemUpdated(self.items.len() - 1));
            }
        }
        self.record_flush_stats(started.elapsed());
        cx.notify();
    }

    /// Headless-testable state-machine ingestion through the 16 ms batcher
    /// (without requiring a GPUI `Context`).
    pub fn push_event_headless(&mut self, event: AgentEvent) -> bool {
        match self.batcher.push(event) {
            BatchAction::Buffered => false,
            BatchAction::FlushImmediate(events) => {
                let started = Instant::now();
                for ev in events {
                    self.apply_event_pure(ev);
                }
                self.record_flush_stats(started.elapsed());
                true
            }
        }
    }

    /// Headless flush of staged deltas for benchmarks and unit tests.
    pub fn flush_headless(&mut self) -> Duration {
        let flushed = self.batcher.flush();
        if flushed.is_empty() {
            return Duration::ZERO;
        }
        let started = Instant::now();
        for ev in flushed {
            self.apply_event_pure(ev);
        }
        let elapsed = started.elapsed();
        self.record_flush_stats(elapsed);
        elapsed
    }

    fn record_flush_stats(&mut self, elapsed: Duration) {
        self.perf.raw_deltas = self.batcher.raw_deltas_received();
        self.perf.flushes = self.batcher.flushes_emitted();
        let micros = elapsed.as_micros().min(u64::MAX as u128) as u64;
        self.perf.max_flush_micros = self.perf.max_flush_micros.max(micros);
    }

    /// Applies one canonical [`AgentEvent`] directly to the retained item list.
    pub fn apply_event_pure(&mut self, event: AgentEvent) {
        match event {
            AgentEvent::TurnStarted { turn_id } => {
                self.telemetry.active_turn = Some(turn_id);
                self.telemetry.last_stop_reason = None;
            }
            AgentEvent::ReasoningDelta { turn_id, text } => {
                if let Some(ConversationItem::Reasoning {
                    turn_id: existing,
                    text: buf,
                    ..
                }) = self.items.last_mut()
                {
                    if existing == &turn_id {
                        buf.push_str(&text);
                        return;
                    }
                }
                self.items.push(ConversationItem::Reasoning {
                    turn_id,
                    text,
                    collapsed: false,
                });
            }
            AgentEvent::MessageDelta { turn_id, text } => {
                if let Some(ConversationItem::Assistant {
                    turn_id: existing,
                    markdown,
                    streaming,
                }) = self.items.last_mut()
                {
                    if existing == &turn_id && *streaming {
                        markdown.push_delta(&text);
                        return;
                    }
                }
                let mut markdown = IncrementalMarkdown::new();
                markdown.push_delta(&text);
                self.items.push(ConversationItem::Assistant {
                    turn_id,
                    markdown,
                    streaming: true,
                });
            }
            AgentEvent::ToolCallRequested {
                turn_id,
                call_id,
                tool_name,
                arguments,
                requires_approval,
                preview_diff,
            } => {
                let parsed_diff = preview_diff
                    .as_ref()
                    .map(|d| parse_unified_diff_lines(&d.patch, 400))
                    .unwrap_or_default();
                let status = if requires_approval {
                    ToolCardStatus::AwaitingApproval
                } else {
                    ToolCardStatus::Running
                };
                if let Some(ConversationItem::Tool {
                    status: existing_status,
                    preview_diff: existing_diff,
                    parsed_diff: existing_parsed,
                    ..
                }) = self
                    .items
                    .iter_mut()
                    .find(|it| matches!(it, ConversationItem::Tool { call_id: cid, .. } if cid == &call_id))
                {
                    *existing_status = status;
                    if preview_diff.is_some() {
                        *existing_diff = preview_diff;
                        *existing_parsed = parsed_diff;
                    }
                    return;
                }
                self.items.push(ConversationItem::Tool {
                    turn_id,
                    call_id,
                    tool_name,
                    arguments,
                    preview_diff,
                    parsed_diff,
                    status,
                    output: None,
                    resolved_by: None,
                });
            }
            AgentEvent::ToolCallCompleted {
                turn_id,
                call_id,
                success,
                output,
            } => {
                if let Some(ConversationItem::Tool {
                    status,
                    output: out_slot,
                    ..
                }) = self
                    .items
                    .iter_mut()
                    .find(|it| matches!(it, ConversationItem::Tool { call_id: cid, .. } if cid == &call_id))
                {
                    *status = ToolCardStatus::Completed { success };
                    *out_slot = Some(output);
                    return;
                }
                self.items.push(ConversationItem::Tool {
                    turn_id,
                    call_id,
                    tool_name: "tool".into(),
                    arguments: Value::Null,
                    preview_diff: None,
                    parsed_diff: Vec::new(),
                    status: ToolCardStatus::Completed { success },
                    output: Some(output),
                    resolved_by: None,
                });
            }
            AgentEvent::ArtifactUpdated {
                turn_id,
                path,
                summary,
            } => {
                self.items.push(ConversationItem::Artifact {
                    turn_id,
                    path,
                    summary,
                });
            }
            AgentEvent::UsageUpdated {
                input_tokens,
                output_tokens,
                ..
            } => {
                self.telemetry.input_tokens = input_tokens;
                self.telemetry.output_tokens = output_tokens;
            }
            AgentEvent::TurnCompleted {
                turn_id,
                stop_reason,
            } => {
                for item in &mut self.items {
                    if let ConversationItem::Assistant {
                        turn_id: tid,
                        markdown,
                        streaming,
                    } = item
                    {
                        if tid == &turn_id && *streaming {
                            markdown.finish();
                            *streaming = false;
                        }
                    }
                }
                if self.telemetry.active_turn.as_ref() == Some(&turn_id) {
                    self.telemetry.active_turn = None;
                }
                self.telemetry.last_stop_reason = Some(stop_reason);
            }
            AgentEvent::Error {
                turn_id,
                code,
                message,
                recoverable,
            } => {
                self.items.push(ConversationItem::Error {
                    turn_id,
                    code,
                    message,
                    recoverable,
                });
            }
        }
    }
}
