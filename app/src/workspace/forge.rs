//! Workspace integration for Velum Forge (`ViewKind::Forge`):
//! server startup, live Velum Code Agent telemetry bridge, GitHub update badge,
//! and IPC handling for one-click "Send to Velum Code Agent" dispatch.
use std::path::PathBuf;

use gpui::*;

use crate::backend;
use crate::forge::{AgentTelemetryPayload, ForgeEvent};
use crate::workspace::open_external_url;
use crate::{Notification, ViewKind, Workspace};

impl Workspace {
    pub(crate) fn open_forge_view(&mut self, cx: &mut Context<Self>) {
        let ws = PathBuf::from(self.workspace_path());
        self.forge.update(cx, |f, cx| {
            f.set_workspace_dir(ws, cx);
            f.ensure_started(cx);
        });
        self.sync_forge_agent_telemetry(true, cx);
    }

    pub(crate) fn forge_badge(&self, cx: &App) -> Option<String> {
        let forge = self.forge.read(cx);
        if forge.update_available() {
            Some("↑".into())
        } else if forge.is_running() {
            Some("●".into())
        } else {
            None
        }
    }

    pub(crate) fn sync_forge_workspace(&self, cx: &mut Context<Self>) {
        let ws = PathBuf::from(self.workspace_path());
        self.forge.update(cx, |f, cx| f.set_workspace_dir(ws, cx));
    }

    /// Mirrors Velum Code's active AI thread status into both the native Forge header
    /// and the embedded Velum Forge Mission Control Dashboard's live SSE banner.
    pub(crate) fn sync_forge_agent_telemetry(&self, force: bool, cx: &mut Context<Self>) {
        let running_thread = self
            .threads
            .iter()
            .find(|t| t.running || t.monitor.phase.is_active())
            .or_else(|| self.threads.get(self.active));

        let (live_label, payload) = match running_thread {
            Some(thread) => {
                let active = thread.running || thread.monitor.phase.is_active();
                let active_tool = thread
                    .monitor
                    .active_tools
                    .last()
                    .map(|t| t.label())
                    .unwrap_or_default();
                let detail = thread
                    .monitor
                    .detail_text
                    .as_ref()
                    .map(|s| s.to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| thread.monitor.status_text.to_string());
                let phase = thread.monitor.phase.short_label().to_owned();
                let header_label = if active {
                    if !active_tool.is_empty() {
                        Some(format!("{} · {}", thread.bot, active_tool))
                    } else {
                        Some(format!("{} · {}", thread.bot, phase))
                    }
                } else {
                    None
                };
                (
                    header_label,
                    AgentTelemetryPayload {
                        active,
                        source: "velum-code-2".into(),
                        thread_title: thread.title.to_string(),
                        bot: thread.bot.to_string(),
                        phase,
                        active_tool,
                        detail,
                        workspace: self.workspace_path(),
                    },
                )
            }
            None => (
                None,
                AgentTelemetryPayload {
                    active: false,
                    source: "velum-code-2".into(),
                    thread_title: String::new(),
                    bot: String::new(),
                    phase: "Idle".into(),
                    active_tool: String::new(),
                    detail: String::new(),
                    workspace: self.workspace_path(),
                },
            ),
        };

        self.forge.update(cx, |f, cx| {
            f.set_agent_live_label(live_label, cx);
            f.push_agent_telemetry(payload, force);
        });
    }

    pub(crate) fn handle_forge_event(
        &mut self,
        event: &ForgeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            ForgeEvent::SendToAgent {
                title,
                prompt,
                asset_dir,
            } => {
                if self.view != ViewKind::Chat {
                    self.agent_dock_open = true;
                }
                let formatted = if asset_dir.trim().is_empty() {
                    prompt.clone()
                } else {
                    format!("[Velum Forge Task: {title}]\nAsset Directory: {asset_dir}\n\n{prompt}")
                };
                self.composer.update(cx, |s, cx| {
                    s.set_value(formatted, window, cx);
                    s.focus(window, cx);
                });
                self.notifications.push(Notification {
                    tab: None,
                    text: format!(
                        "Loaded Forge task '{title}' into Agent Dock — press Enter to run live."
                    ),
                    error: false,
                });
                cx.notify();
            }
            ForgeEvent::OpenExternalUrl(url) => {
                open_external_url(url);
            }
            ForgeEvent::OpenForgeFolder(path) => {
                if let Some(app) = self.app_handle() {
                    let path_str = path.to_string_lossy().into_owned();
                    let _ = backend::open_path(&app, &path_str);
                }
            }
            ForgeEvent::Open3dViewport { path, title } => {
                if crate::gpu_viewport::is_model_path(path) {
                    self.view = ViewKind::Editor;
                    self.preview_open = true;
                    let model_path = path.clone();
                    self.preview.update(cx, |p, cx| {
                        p.set_obscured(false, cx);
                        p.open_model(model_path, cx);
                    });
                    self.notifications.push(Notification {
                        tab: None,
                        text: format!("Opened '{title}' in native wgpu 3D PBR Viewport."),
                        error: false,
                    });
                } else {
                    self.notifications.push(Notification {
                        tab: None,
                        text: format!(
                            "Unsupported 3D viewport format for '{title}' (.glb/.gltf/.obj required)."
                        ),
                        error: true,
                    });
                }
                cx.notify();
            }
            ForgeEvent::ToggleAgentDock => {
                self.agent_dock_open = !self.agent_dock_open;
                self.save_shell_preferences();
                cx.notify();
            }
            ForgeEvent::Notify { text, error } => {
                self.notifications.push(Notification {
                    tab: None,
                    text: text.clone(),
                    error: *error,
                });
                cx.notify();
            }
        }
    }
}
