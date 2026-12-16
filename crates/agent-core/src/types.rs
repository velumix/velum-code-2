//! Canonical domain types and event vocabulary shared across all [`AgentProvider`]
//! adapters, GPUI session views, and remote bridges (such as Discord).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SessionId(pub String);

impl SessionId {
    pub fn generate() -> Self {
        Self(Uuid::new_v4().to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<String> for SessionId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for SessionId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TurnId(pub String);

impl TurnId {
    pub fn generate() -> Self {
        Self(Uuid::new_v4().to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<String> for TurnId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for TurnId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl fmt::Display for TurnId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ToolCallId(pub String);

impl ToolCallId {
    pub fn generate() -> Self {
        Self(Uuid::new_v4().to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<String> for ToolCallId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for ToolCallId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl fmt::Display for ToolCallId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ProviderKind {
    Muse,
    Antigravity,
    CodexCli,
}

impl ProviderKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Muse => "muse",
            Self::Antigravity => "antigravity",
            Self::CodexCli => "codex_cli",
        }
    }

    pub fn default_display_name(self) -> &'static str {
        match self {
            Self::Muse => "Muse",
            Self::Antigravity => "Antigravity",
            Self::CodexCli => "Codex CLI",
        }
    }
}

impl fmt::Display for ProviderKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.default_display_name())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderCapabilities {
    pub supports_streaming_deltas: bool,
    pub supports_reasoning_traces: bool,
    pub supports_tool_approvals: bool,
    pub supports_session_resume: bool,
    pub supports_mid_turn_cancel: bool,
    pub supports_workspace_diffs: bool,
}

impl ProviderCapabilities {
    /// Convenience constructor with all core capabilities enabled.
    pub fn full() -> Self {
        Self {
            supports_streaming_deltas: true,
            supports_reasoning_traces: true,
            supports_tool_approvals: true,
            supports_session_resume: true,
            supports_mid_turn_cancel: true,
            supports_workspace_diffs: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionConfig {
    pub workspace_root: PathBuf,
    pub model: Option<String>,
    pub system_prompt: Option<String>,
    pub auto_approve_read_only: bool,
    pub env_overrides: Vec<(String, String)>,
}

impl SessionConfig {
    pub fn new(workspace_root: impl Into<PathBuf>) -> Self {
        Self {
            workspace_root: workspace_root.into(),
            model: None,
            system_prompt: None,
            auto_approve_read_only: false,
            env_overrides: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserPrompt {
    pub text: String,
    pub attachments: Vec<Attachment>,
}

impl UserPrompt {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            attachments: Vec::new(),
        }
    }

    pub fn with_attachment(mut self, attachment: Attachment) -> Self {
        self.attachments.push(attachment);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Attachment {
    FilePath(PathBuf),
    CodeSelection {
        path: PathBuf,
        start_line: u32,
        end_line: u32,
        content: String,
    },
    Image {
        mime_type: String,
        #[serde(with = "arc_bytes_serde")]
        bytes: Arc<[u8]>,
    },
}

mod arc_bytes_serde {
    use serde::{Deserialize, Deserializer, Serializer};
    use std::sync::Arc;

    pub fn serialize<S: Serializer>(bytes: &Arc<[u8]>, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(bytes)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Arc<[u8]>, D::Error> {
        let vec = Vec::<u8>::deserialize(deserializer)?;
        Ok(Arc::from(vec))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApprovalDecision {
    ApproveOnce,
    ApproveForSession,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnifiedDiff {
    pub path: PathBuf,
    pub patch: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StopReason {
    EndTurn,
    Cancelled,
    MaxTokens,
    ToolError,
    ProviderFailure,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProviderErrorCode {
    AuthFailed,
    ProcessExited,
    TransportError,
    ProtocolMismatch,
    RateLimited,
    Timeout,
}

impl fmt::Display for ProviderErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Self::AuthFailed => "auth_failed",
            Self::ProcessExited => "process_exited",
            Self::TransportError => "transport_error",
            Self::ProtocolMismatch => "protocol_mismatch",
            Self::RateLimited => "rate_limited",
            Self::Timeout => "timeout",
        };
        f.write_str(label)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AgentEvent {
    TurnStarted {
        turn_id: TurnId,
    },
    ReasoningDelta {
        turn_id: TurnId,
        text: String,
    },
    MessageDelta {
        turn_id: TurnId,
        text: String,
    },
    ToolCallRequested {
        turn_id: TurnId,
        call_id: ToolCallId,
        tool_name: String,
        arguments: Value,
        requires_approval: bool,
        preview_diff: Option<UnifiedDiff>,
    },
    ToolCallCompleted {
        turn_id: TurnId,
        call_id: ToolCallId,
        success: bool,
        output: Value,
    },
    ArtifactUpdated {
        turn_id: TurnId,
        path: PathBuf,
        summary: String,
    },
    UsageUpdated {
        turn_id: TurnId,
        input_tokens: u64,
        output_tokens: u64,
    },
    TurnCompleted {
        turn_id: TurnId,
        stop_reason: StopReason,
    },
    Error {
        turn_id: Option<TurnId>,
        code: ProviderErrorCode,
        message: String,
        recoverable: bool,
    },
}

impl AgentEvent {
    /// Returns the turn ID associated with this event, when scoped to a turn.
    pub fn turn_id(&self) -> Option<&TurnId> {
        match self {
            Self::TurnStarted { turn_id }
            | Self::ReasoningDelta { turn_id, .. }
            | Self::MessageDelta { turn_id, .. }
            | Self::ToolCallRequested { turn_id, .. }
            | Self::ToolCallCompleted { turn_id, .. }
            | Self::ArtifactUpdated { turn_id, .. }
            | Self::UsageUpdated { turn_id, .. }
            | Self::TurnCompleted { turn_id, .. } => Some(turn_id),
            Self::Error { turn_id, .. } => turn_id.as_ref(),
        }
    }
}
