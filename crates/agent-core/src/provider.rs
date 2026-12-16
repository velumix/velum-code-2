//! Object-safe async [`AgentProvider`] and [`AgentSession`] traits.

use async_trait::async_trait;
use futures::stream::BoxStream;

use crate::error::ProviderError;
use crate::types::{
    AgentEvent, ApprovalDecision, ProviderCapabilities, ProviderKind, SessionConfig, SessionId,
    ToolCallId, TurnId, UserPrompt,
};

/// Canonical bounded stream of normalized events emitted by one agent turn.
pub type AgentEventStream = BoxStream<'static, Result<AgentEvent, ProviderError>>;

/// Provider-level factory & capability contract.
///
/// Object-safe so GPUI views, registries, and bridges can hold `Arc<dyn AgentProvider>`
/// and switch runtimes dynamically at runtime.
#[async_trait]
pub trait AgentProvider: Send + Sync + 'static {
    fn kind(&self) -> ProviderKind;
    fn display_name(&self) -> &str;
    fn capabilities(&self) -> ProviderCapabilities;

    /// Verifies binary availability, auth tokens, or daemon reachability.
    async fn health_check(&self) -> Result<(), ProviderError>;

    /// Initializes or resumes an agent session bound to a workspace.
    async fn open_session(
        &self,
        config: SessionConfig,
        resume_id: Option<SessionId>,
    ) -> Result<Box<dyn AgentSession>, ProviderError>;
}

/// Active workspace-bound agent session supporting multi-turn streaming,
/// interactive tool approvals, mid-turn cancellation, and clean teardown.
#[async_trait]
pub trait AgentSession: Send + Sync + 'static {
    fn id(&self) -> &SessionId;
    fn provider_kind(&self) -> ProviderKind;

    /// Submits a user turn and returns a bounded stream of canonical events.
    async fn send_turn(&self, prompt: UserPrompt) -> Result<AgentEventStream, ProviderError>;

    /// Resolves a pending tool or command execution approval request.
    async fn respond_approval(
        &self,
        call_id: ToolCallId,
        decision: ApprovalDecision,
    ) -> Result<(), ProviderError>;

    /// Requests cooperative or signal-based cancellation of the active turn.
    async fn cancel_turn(&self, turn_id: &TurnId) -> Result<(), ProviderError>;

    /// Cleanly tears down child processes, IPC sockets, or server-side leases.
    async fn close(&self) -> Result<(), ProviderError>;
}
