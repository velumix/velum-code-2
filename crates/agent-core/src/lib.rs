//! `agent-core` — Unified async [`AgentProvider`] & [`AgentSession`] trait layer,
//! canonical [`AgentEvent`] stream vocabulary, dynamic [`ProviderRegistry`],
//! multi-consumer [`SessionMultiplexer`] (GPUI + Discord fan-out), deterministic
//! [`MockAgentProvider`], and shared contract conformance assertions.

pub mod conformance;
pub mod error;
pub mod mock;
pub mod multiplexer;
pub mod provider;
pub mod registry;
pub mod telemetry;
pub mod types;

pub use error::ProviderError;
pub use mock::{MockAgentProvider, MockStep, MockTurnScript};
pub use multiplexer::{MultiplexedItem, SessionMultiplexer, DEFAULT_BROADCAST_CAPACITY};
pub use provider::{AgentEventStream, AgentProvider, AgentSession};
pub use registry::{ProviderDescriptor, ProviderHealth, ProviderRegistry};
pub use telemetry::{user_facing_fallback, SessionSupervisor, TurnTelemetry};
pub use types::{
    AgentEvent, ApprovalDecision, Attachment, ProviderCapabilities, ProviderErrorCode,
    ProviderKind, SessionConfig, SessionId, StopReason, ToolCallId, TurnId, UnifiedDiff,
    UserPrompt,
};
