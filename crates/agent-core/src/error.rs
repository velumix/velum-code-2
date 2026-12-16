//! Structured, serializable error type returned across [`AgentProvider`] and
//! [`AgentSession`] boundaries.

use crate::types::{ProviderErrorCode, ProviderKind};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Error)]
#[error("[{code}] {message}")]
pub struct ProviderError {
    pub code: ProviderErrorCode,
    pub message: String,
    pub recoverable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<ProviderKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl ProviderError {
    pub fn new(code: ProviderErrorCode, message: impl Into<String>, recoverable: bool) -> Self {
        Self {
            code,
            message: message.into(),
            recoverable,
            provider: None,
            detail: None,
        }
    }

    pub fn with_provider(mut self, provider: ProviderKind) -> Self {
        self.provider = Some(provider);
        self
    }

    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn auth_failed(message: impl Into<String>) -> Self {
        Self::new(ProviderErrorCode::AuthFailed, message, false)
    }

    pub fn process_exited(message: impl Into<String>) -> Self {
        Self::new(ProviderErrorCode::ProcessExited, message, false)
    }

    pub fn transport(message: impl Into<String>, recoverable: bool) -> Self {
        Self::new(ProviderErrorCode::TransportError, message, recoverable)
    }

    pub fn protocol_mismatch(message: impl Into<String>) -> Self {
        Self::new(ProviderErrorCode::ProtocolMismatch, message, false)
    }

    pub fn rate_limited(message: impl Into<String>) -> Self {
        Self::new(ProviderErrorCode::RateLimited, message, true)
    }

    pub fn timeout(message: impl Into<String>) -> Self {
        Self::new(ProviderErrorCode::Timeout, message, true)
    }
}
