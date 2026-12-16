//! Feature-flagged (`--features unified-agent-runtime`) bridge hosting the
//! unified `agent-core` `ProviderRegistry`, `SessionSupervisor`, GPUI
//! `AgentSessionView`, and optional `DiscordBridgeService` inside `velum-code-2`.

#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use agent_bridge_discord::{DiscordBridgeConfig, DiscordBridgeService, HttpDiscordApi};
use agent_core::{ProviderKind, ProviderRegistry, SessionSupervisor};
use agent_provider_antigravity::{AntigravityConfig, AntigravityProvider};
use agent_provider_codex::{CodexCliProvider, CodexConfig};
use agent_provider_muse::{MuseConfig, MuseProvider};
use agent_ui_gpui::{bind_default_keys, AgentSessionModel, AgentSessionView};
use gpui::{App, AppContext as _, Entity};

/// Process-wide unified agent runtime, initialized lazily when the feature is enabled.
pub struct UnifiedAgentRuntime {
    tokio_rt: tokio::runtime::Runtime,
    registry: ProviderRegistry,
    supervisor: SessionSupervisor,
    discord: Mutex<Option<Arc<DiscordBridgeService>>>,
}

static GLOBAL_RUNTIME: OnceLock<Arc<UnifiedAgentRuntime>> = OnceLock::new();

impl UnifiedAgentRuntime {
    /// Builds the Tokio runtime, registers Codex CLI, Antigravity, and (when
    /// `MUSE_BASE_URL` is configured) Muse into [`ProviderRegistry`].
    pub fn build() -> Result<Self, String> {
        let tokio_rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("velum-agent-core")
            .enable_all()
            .build()
            .map_err(|e| format!("Failed creating unified agent Tokio runtime: {e}"))?;

        let registry = ProviderRegistry::new();
        registry.register(CodexCliProvider::new(CodexConfig::default()));
        registry.register(AntigravityProvider::new(AntigravityConfig::default()));
        if let Ok(base_url) = std::env::var("MUSE_BASE_URL") {
            if !base_url.trim().is_empty() {
                if let Ok(muse) = MuseProvider::new(MuseConfig::new(base_url)) {
                    registry.register(muse);
                }
            }
        }

        Ok(Self {
            tokio_rt,
            registry,
            supervisor: SessionSupervisor::new(),
            discord: Mutex::new(None),
        })
    }

    pub fn registry(&self) -> &ProviderRegistry {
        &self.registry
    }

    pub fn supervisor(&self) -> &SessionSupervisor {
        &self.supervisor
    }

    pub fn handle(&self) -> tokio::runtime::Handle {
        self.tokio_rt.handle().clone()
    }

    /// Creates a GPUI `AgentSessionModel` + virtualized `AgentSessionView`
    /// backed by this runtime's [`ProviderRegistry`].
    pub fn create_session_view(
        &self,
        initial_provider: ProviderKind,
        workspace_root: PathBuf,
        cx: &mut App,
    ) -> Entity<AgentSessionView> {
        bind_default_keys(cx);
        let registry = self.registry.clone();
        let handle = self.handle();
        let model =
            cx.new(move |_cx| AgentSessionModel::new(registry, initial_provider, Some(handle)));
        cx.new(move |cx| AgentSessionView::new(model, workspace_root, cx))
    }

    /// Attaches an optional Discord bridge when bot token + webhook URL are configured.
    pub fn enable_discord_bridge(
        &self,
        config: DiscordBridgeConfig,
        bot_token: String,
        webhook_url: String,
    ) -> Result<Arc<DiscordBridgeService>, String> {
        let api = Arc::new(HttpDiscordApi::new(bot_token, webhook_url)?);
        let bridge = Arc::new(DiscordBridgeService::new(
            config,
            api,
            self.registry.clone(),
        ));
        *self.discord.lock().unwrap_or_else(|p| p.into_inner()) = Some(bridge.clone());
        Ok(bridge)
    }

    /// Gracefully closes all supervised provider sessions and shuts down Discord tasks.
    pub fn shutdown(&self) {
        if let Some(bridge) = self
            .discord
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            bridge.shutdown();
        }
        self.tokio_rt
            .block_on(self.supervisor.shutdown_all(Duration::from_secs(3)));
    }
}

/// Initializes (or returns) the global [`UnifiedAgentRuntime`].
pub fn global() -> Result<Arc<UnifiedAgentRuntime>, String> {
    if let Some(rt) = GLOBAL_RUNTIME.get() {
        return Ok(rt.clone());
    }
    let rt = Arc::new(UnifiedAgentRuntime::build()?);
    let _ = GLOBAL_RUNTIME.set(rt.clone());
    Ok(GLOBAL_RUNTIME.get().cloned().unwrap_or(rt))
}

/// Called during `velum-code-2` exit to cleanly reap all supervised child
/// processes and close Discord bridge tasks.
pub fn shutdown_global() {
    if let Some(rt) = GLOBAL_RUNTIME.get() {
        rt.shutdown();
    }
}
