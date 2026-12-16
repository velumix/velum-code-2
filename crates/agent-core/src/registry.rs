//! Dynamic [`ProviderRegistry`] for registering, querying, health-checking, and
//! opening sessions against heterogeneous [`AgentProvider`] implementations.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};
use std::time::Instant;

use futures::future::join_all;
use serde::{Deserialize, Serialize};

use crate::error::ProviderError;
use crate::provider::{AgentProvider, AgentSession};
use crate::types::{ProviderCapabilities, ProviderKind, SessionConfig, SessionId};

/// Static metadata snapshot for a registered provider, suitable for driving
/// GPUI provider pickers and Discord `/session` command choices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderDescriptor {
    pub kind: ProviderKind,
    pub display_name: String,
    pub capabilities: ProviderCapabilities,
}

/// Result of running [`AgentProvider::health_check`] for one provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderHealth {
    pub kind: ProviderKind,
    pub display_name: String,
    pub healthy: bool,
    pub latency_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ProviderError>,
}

/// Thread-safe registry of runtime [`AgentProvider`] adapters keyed by [`ProviderKind`].
#[derive(Clone, Default)]
pub struct ProviderRegistry {
    providers: Arc<RwLock<BTreeMap<ProviderKind, Arc<dyn AgentProvider>>>>,
}

impl ProviderRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers (or replaces) a provider adapter under its [`ProviderKind`].
    pub fn register<P: AgentProvider>(&self, provider: P) -> Option<Arc<dyn AgentProvider>> {
        self.register_arc(Arc::new(provider))
    }

    /// Registers a pre-wrapped `Arc<dyn AgentProvider>`.
    pub fn register_arc(
        &self,
        provider: Arc<dyn AgentProvider>,
    ) -> Option<Arc<dyn AgentProvider>> {
        let kind = provider.kind();
        self.providers
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .insert(kind, provider)
    }

    /// Removes a provider by kind, returning the previous handle if present.
    pub fn unregister(&self, kind: ProviderKind) -> Option<Arc<dyn AgentProvider>> {
        self.providers
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&kind)
    }

    /// Looks up a registered provider by kind.
    pub fn get(&self, kind: ProviderKind) -> Option<Arc<dyn AgentProvider>> {
        self.providers
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(&kind)
            .cloned()
    }

    /// Returns whether a provider is registered for `kind`.
    pub fn contains(&self, kind: ProviderKind) -> bool {
        self.providers
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .contains_key(&kind)
    }

    /// Returns deterministic descriptors for every registered provider.
    pub fn list(&self) -> Vec<ProviderDescriptor> {
        self.providers
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .map(|p| ProviderDescriptor {
                kind: p.kind(),
                display_name: p.display_name().to_owned(),
                capabilities: p.capabilities(),
            })
            .collect()
    }

    /// Queries capabilities for a single registered provider.
    pub fn capabilities(&self, kind: ProviderKind) -> Option<ProviderCapabilities> {
        self.get(kind).map(|p| p.capabilities())
    }

    /// Runs [`AgentProvider::health_check`] for a single provider.
    pub async fn health_check(&self, kind: ProviderKind) -> ProviderHealth {
        let Some(provider) = self.get(kind) else {
            return ProviderHealth {
                kind,
                display_name: kind.default_display_name().to_owned(),
                healthy: false,
                latency_ms: 0,
                error: Some(
                    ProviderError::transport(format!("Provider {kind} is not registered."), false)
                        .with_provider(kind),
                ),
            };
        };
        probe_provider(provider).await
    }

    /// Runs [`AgentProvider::health_check`] concurrently across all registered providers.
    pub async fn health_check_all(&self) -> Vec<ProviderHealth> {
        let providers: Vec<Arc<dyn AgentProvider>> = self
            .providers
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .cloned()
            .collect();
        join_all(providers.into_iter().map(probe_provider)).await
    }

    /// Opens or resumes a session using the registered provider for `kind`.
    pub async fn open_session(
        &self,
        kind: ProviderKind,
        config: SessionConfig,
        resume_id: Option<SessionId>,
    ) -> Result<Box<dyn AgentSession>, ProviderError> {
        let provider = self.get(kind).ok_or_else(|| {
            ProviderError::transport(format!("Provider {kind} is not registered."), false)
                .with_provider(kind)
        })?;
        tracing::debug!(
            provider.kind = kind.as_str(),
            resumed = resume_id.is_some(),
            workspace = %config.workspace_root.display(),
            "opening agent session"
        );
        provider.open_session(config, resume_id).await
    }
}

async fn probe_provider(provider: Arc<dyn AgentProvider>) -> ProviderHealth {
    let kind = provider.kind();
    let display_name = provider.display_name().to_owned();
    let started = Instant::now();
    match provider.health_check().await {
        Ok(()) => ProviderHealth {
            kind,
            display_name,
            healthy: true,
            latency_ms: started.elapsed().as_millis().min(u64::MAX as u128) as u64,
            error: None,
        },
        Err(err) => ProviderHealth {
            kind,
            display_name,
            healthy: false,
            latency_ms: started.elapsed().as_millis().min(u64::MAX as u128) as u64,
            error: Some(err),
        },
    }
}
