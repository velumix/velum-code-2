//! Agent Tools / MCP Bridge permissions, provider MCP registrations, workspace
//! read/write access checks, sanitized diagnostics, and Omnichannel Gateways &
//! Inbound Webhooks management inside Settings.
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::Textarea,
    v_flex, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
};

use crate::backend::{self, Provider, RemoteStatus, ToolBridgePermissions};
use crate::ui::UiStyled as _;
use crate::{palette as c, Notification, SettingsCategory, ViewKind, Workspace, MONO};

/// Collapsible state for the verbose diagnostics card (collapsed by default).
static DIAGNOSTICS_EXPANDED: AtomicBool = AtomicBool::new(false);
/// In-flight guard for background gateway & webhook mutations/pings.
static GW_BUSY: AtomicBool = AtomicBool::new(false);

fn diagnostics_expanded() -> bool {
    DIAGNOSTICS_EXPANDED.load(Ordering::Relaxed)
}

fn set_diagnostics_expanded(expanded: bool) {
    DIAGNOSTICS_EXPANDED.store(expanded, Ordering::Relaxed);
}

fn gw_is_busy() -> bool {
    GW_BUSY.load(Ordering::Relaxed)
}

fn set_gw_busy(busy: bool) {
    GW_BUSY.store(busy, Ordering::Relaxed);
}

/// Resolves the active remote origin for Inbound Webhook URLs with strict priority:
/// Tailscale HTTPS > Cloudflare Tunnel > LAN HTTP > USB (`http://127.0.0.1:43827`).
/// Returns `None` when no remote transport is enabled so we never emit a broken portless URL.
fn resolve_webhook_origin(status: Option<&RemoteStatus>) -> Option<String> {
    let s = status?;
    resolve_webhook_origin_parts(
        s.enabled,
        s.url.as_deref(),
        s.tunnel_enabled,
        s.tunnel_url.as_deref(),
        s.lan_enabled,
        s.lan_url.as_deref(),
        s.usb.is_some(),
    )
}

fn resolve_webhook_origin_parts(
    tailscale_enabled: bool,
    tailscale_url: Option<&str>,
    tunnel_enabled: bool,
    tunnel_url: Option<&str>,
    lan_enabled: bool,
    lan_url: Option<&str>,
    usb_connected: bool,
) -> Option<String> {
    if tailscale_enabled {
        if let Some(url) = tailscale_url.map(str::trim).filter(|u| !u.is_empty()) {
            return Some(url.trim_end_matches('/').to_owned());
        }
    }
    if tunnel_enabled {
        if let Some(url) = tunnel_url.map(str::trim).filter(|u| !u.is_empty()) {
            return Some(url.trim_end_matches('/').to_owned());
        }
    }
    if lan_enabled {
        if let Some(url) = lan_url.map(str::trim).filter(|u| !u.is_empty()) {
            return Some(url.trim_end_matches('/').to_owned());
        }
    }
    if usb_connected {
        return Some("http://127.0.0.1:43827".to_owned());
    }
    None
}

impl Workspace {
    /// Updates the approval mode (`yolo`) for the active thread (or global default
    /// when not in a bot conversation) and synchronizes the active backend session when idle.
    pub(crate) fn set_approval_mode(&mut self, yolo: bool, cx: &mut Context<Self>) {
        let per_thread = self
            .threads
            .get(self.active)
            .is_some_and(|t| t.yolo.is_some());
        if per_thread {
            if let Some(thread) = self.threads.get_mut(self.active) {
                thread.yolo = Some(yolo);
            }
        } else {
            self.yolo = yolo;
            self.save_shell_preferences();
        }
        if let (Some(app), Some(session_id)) = (
            self.app_handle(),
            self.threads
                .get(self.active)
                .and_then(|t| t.session.clone()),
        ) {
            if let Err(err) = backend::set_permissions(&app, &session_id, yolo) {
                self.tools_notice = Some((
                    format!("Saved preference; active turn keeps prior mode ({err})."),
                    false,
                ));
            }
        }
        cx.notify();
    }

    /// Updates the global default tool approval mode from Settings and syncs
    /// the active thread when it does not carry a per-bot override.
    pub(crate) fn set_global_approval_mode(&mut self, yolo: bool, cx: &mut Context<Self>) {
        self.yolo = yolo;
        self.save_shell_preferences();
        let uses_global = self
            .threads
            .get(self.active)
            .is_some_and(|t| t.yolo.is_none());
        if uses_global {
            if let (Some(app), Some(session_id)) = (
                self.app_handle(),
                self.threads
                    .get(self.active)
                    .and_then(|t| t.session.clone()),
            ) {
                if let Err(err) = backend::set_permissions(&app, &session_id, yolo) {
                    self.tools_notice = Some((
                        format!("Saved preference; active turn keeps prior mode ({err})."),
                        false,
                    ));
                }
            }
        }
        cx.notify();
    }

    /// Loads MCP / Agent Tools status and runs a lightweight read-only workspace access probe.
    pub(crate) fn refresh_agent_tools(&mut self, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let workspace = self.workspace_path();
        let session_id = self
            .threads
            .get(self.active)
            .and_then(|t| t.session.clone());
        self.tools_loading = true;
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let status = backend::agent_tools_status(&app);
            let access = backend::workspace_check(&app, &workspace, false, session_id.as_deref());
            let _ = tx.send((status, access));
        });
        cx.spawn(async move |this, cx| {
            let Ok((status, access)) = rx.await else {
                let _ = this.update(cx, |this, cx| {
                    this.tools_loading = false;
                    cx.notify();
                });
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.tools_loading = false;
                if let Ok(perms) =
                    serde_json::from_value::<ToolBridgePermissions>(status["permissions"].clone())
                {
                    this.tools_permissions = perms;
                }
                this.tools_status = Some(status);
                this.workspace_access = Some(access);
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn update_tool_permissions(
        &mut self,
        next: ToolBridgePermissions,
        cx: &mut Context<Self>,
    ) {
        if self.tools_loading {
            return;
        }
        let Some(app) = self.app_handle() else {
            return;
        };
        self.tools_loading = true;
        self.tools_notice = Some(("Saving Agent Tools / MCP permissions…".into(), false));
        cx.notify();

        let next_for_thread = next.clone();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::agent_tools_configure(&app, next_for_thread));
        });
        cx.spawn(async move |this, cx| {
            let res = rx
                .await
                .unwrap_or_else(|_| Err("Permission save interrupted.".into()));
            let _ = this.update(cx, |this, cx| {
                this.tools_loading = false;
                match res {
                    Ok(status) => {
                        this.tools_permissions = next;
                        this.tools_status = Some(status);
                        this.tools_notice =
                            Some(("Saved Agent Tools / MCP permissions.".into(), false));
                    }
                    Err(err) => {
                        this.tools_notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn disconnect_mcp_provider(&mut self, provider: Provider, cx: &mut Context<Self>) {
        if self.tools_loading {
            return;
        }
        let Some(app) = self.app_handle() else {
            return;
        };
        self.tools_loading = true;
        self.tools_notice = Some((
            format!("Removing Velum MCP entry for {}…", provider.label()),
            false,
        ));
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::agent_tools_disconnect(&app, provider));
        });
        cx.spawn(async move |this, cx| {
            let res = rx
                .await
                .unwrap_or_else(|_| Err("Disconnect operation interrupted.".into()));
            let _ = this.update(cx, |this, cx| {
                this.tools_loading = false;
                match res {
                    Ok(status) => {
                        this.tools_status = Some(status);
                        this.tools_notice = Some((
                            format!("Removed Velum MCP entry for {}.", provider.label()),
                            false,
                        ));
                    }
                    Err(err) => {
                        this.tools_notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn run_workspace_write_probe(&mut self, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let workspace = self.workspace_path();
        let session_id = self
            .threads
            .get(self.active)
            .and_then(|t| t.session.clone());
        self.tools_loading = true;
        self.tools_notice = Some(("Probing workspace read/write access…".into(), false));
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::workspace_check(
                &app,
                &workspace,
                true,
                session_id.as_deref(),
            ));
        });
        cx.spawn(async move |this, cx| {
            let Ok(access) = rx.await else {
                let _ = this.update(cx, |this, cx| {
                    this.tools_loading = false;
                    cx.notify();
                });
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.tools_loading = false;
                let ok_msg = format!(
                    "Workspace probe complete: readable={}, writable={}",
                    access.readable,
                    access
                        .writable
                        .map(|w| w.to_string())
                        .unwrap_or_else(|| "skipped".into())
                );
                this.workspace_access = Some(access);
                this.tools_notice = Some((ok_msg, false));
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn run_agent_access_check(&mut self, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let Some(session_id) = self
            .threads
            .get(self.active)
            .and_then(|t| t.session.clone())
        else {
            self.tools_notice = Some((
                "Start or open a conversation first to test live agent workspace access.".into(),
                true,
            ));
            cx.notify();
            return;
        };
        match backend::check_access(&app, &session_id, self.active_yolo()) {
            Ok(()) => {
                self.tools_notice = Some((
                    "Started live agent workspace access diagnostic turn in the Agent panel."
                        .into(),
                    false,
                ));
                if self.view != ViewKind::Chat {
                    self.agent_dock_open = true;
                }
            }
            Err(err) => {
                self.tools_notice = Some((err, true));
            }
        }
        cx.notify();
    }

    pub(crate) fn generate_diagnostics_report(&mut self, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let workspace = self.workspace_path();
        let session_id = self
            .threads
            .get(self.active)
            .and_then(|t| t.session.clone());
        set_diagnostics_expanded(true);
        self.tools_loading = true;
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let val = backend::app_diagnostics(&app, &workspace, session_id.as_deref());
            let pretty = serde_json::to_string_pretty(&val).unwrap_or_else(|_| val.to_string());
            let _ = tx.send(pretty);
        });
        cx.spawn(async move |this, cx| {
            let Ok(pretty) = rx.await else {
                let _ = this.update(cx, |this, cx| {
                    this.tools_loading = false;
                    cx.notify();
                });
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.tools_loading = false;
                this.diagnostics_json = Some(pretty);
                this.tools_notice = Some((
                    "Generated sanitized diagnostics report (credentials & prompts excluded)."
                        .into(),
                    false,
                ));
                cx.notify();
            });
        })
        .detach();
    }

    fn save_gateway_async(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if gw_is_busy() {
            return;
        }
        let Some(app) = self.app_handle() else {
            return;
        };
        let name = self.gw_name_input.read(cx).value().trim().to_string();
        let secret = self.gw_secret_input.read(cx).value().trim().to_string();
        let cfg = backend::GatewayConfig {
            name,
            kind: self.gw_kind.clone(),
            enabled: true,
            workspace: self.workspace_path(),
            secret,
            mirror_team_room: true,
            ..Default::default()
        };
        set_gw_busy(true);
        self.gw_notice = Some(("Saving gateway…".into(), false));
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::save_gateway(&app, cfg));
        });
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let res = rx
                .await
                .unwrap_or_else(|_| Err("Saving gateway was interrupted.".into()));
            set_gw_busy(false);
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |this, cx| {
                    match res {
                        Ok(saved) => {
                            this.gw_name_input
                                .update(cx, |s, cx| s.set_value("", window, cx));
                            this.gw_secret_input
                                .update(cx, |s, cx| s.set_value("", window, cx));
                            this.gw_notice = Some((
                                format!("Saved gateway '{}' (id: {}).", saved.name, saved.id),
                                false,
                            ));
                        }
                        Err(e) => {
                            this.gw_notice = Some((e, true));
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    fn test_gateway_async(&mut self, id: String, cx: &mut Context<Self>) {
        if gw_is_busy() {
            return;
        }
        let Some(app) = self.app_handle() else {
            return;
        };
        set_gw_busy(true);
        self.gw_notice = Some(("Sending test ping…".into(), false));
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::test_gateway(
                &app,
                &id,
                "VelumCode 2.0 gateway test ping — connection healthy.",
            ));
        });
        cx.spawn(async move |this, cx| {
            let res = rx
                .await
                .unwrap_or_else(|_| Err("Gateway test was interrupted.".into()));
            set_gw_busy(false);
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(()) => {
                        this.gw_notice = Some(("Test message delivered.".into(), false));
                    }
                    Err(e) => {
                        this.gw_notice = Some((e, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn delete_gateway_async(&mut self, id: String, cx: &mut Context<Self>) {
        if gw_is_busy() {
            return;
        }
        let Some(app) = self.app_handle() else {
            return;
        };
        set_gw_busy(true);
        self.gw_notice = Some(("Deleting gateway…".into(), false));
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::delete_gateway(&app, &id));
        });
        cx.spawn(async move |this, cx| {
            let res = rx
                .await
                .unwrap_or_else(|_| Err("Delete gateway was interrupted.".into()));
            set_gw_busy(false);
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(()) => {
                        this.gw_notice = Some(("Deleted gateway.".into(), false));
                    }
                    Err(e) => {
                        this.gw_notice = Some((format!("Failed to delete gateway: {e}"), true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_webhook_async(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if gw_is_busy() {
            return;
        }
        let Some(app) = self.app_handle() else {
            return;
        };
        let name = self.wh_name_input.read(cx).value().trim().to_string();
        let route = backend::WebhookRoute {
            name,
            workspace: self.workspace_path(),
            ..Default::default()
        };
        set_gw_busy(true);
        self.gw_notice = Some(("Creating webhook route…".into(), false));
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::save_webhook(&app, route));
        });
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let res = rx
                .await
                .unwrap_or_else(|_| Err("Creating webhook route was interrupted.".into()));
            set_gw_busy(false);
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |this, cx| {
                    match res {
                        Ok(saved) => {
                            this.wh_name_input
                                .update(cx, |s, cx| s.set_value("", window, cx));
                            this.gw_notice = Some((
                                format!(
                                    "Created webhook POST /api/webhooks/{} (Bearer {}).",
                                    saved.id, saved.secret
                                ),
                                false,
                            ));
                        }
                        Err(e) => {
                            this.gw_notice = Some((e, true));
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    fn delete_webhook_async(&mut self, id: String, cx: &mut Context<Self>) {
        if gw_is_busy() {
            return;
        }
        let Some(app) = self.app_handle() else {
            return;
        };
        set_gw_busy(true);
        self.gw_notice = Some(("Deleting webhook route…".into(), false));
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::delete_webhook(&app, &id));
        });
        cx.spawn(async move |this, cx| {
            let res = rx
                .await
                .unwrap_or_else(|_| Err("Delete webhook was interrupted.".into()));
            set_gw_busy(false);
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(()) => {
                        this.gw_notice = Some(("Deleted webhook route.".into(), false));
                    }
                    Err(e) => {
                        this.gw_notice = Some((format!("Failed to delete webhook: {e}"), true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn tools_mcp_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let perms = self.tools_permissions.clone();
        let status = self.tools_status.clone();
        let loading = self.tools_loading;
        let master_on = perms.enabled;
        let ready = status
            .as_ref()
            .and_then(|s| s["ready"].as_bool())
            .unwrap_or(false);
        let browser_ok = status
            .as_ref()
            .and_then(|s| s["browser_available"].as_bool())
            .unwrap_or(false);
        let _native_ok = status
            .as_ref()
            .and_then(|s| s["native_available"].as_bool())
            .unwrap_or(false);
        let colab_ok = status
            .as_ref()
            .and_then(|s| s["colab_available"].as_bool())
            .unwrap_or(false);

        let subgroup_header = |label: &'static str, border_top: bool| {
            let mut hdr = div()
                .px_3p5()
                .py_1p5()
                .bg(c::bg())
                .text_caption()
                .font_semibold()
                .text_color(c::text_subtle())
                .child(label);
            if border_top {
                hdr = hdr.border_t_1().border_color(c::border());
            }
            hdr
        };

        let toggle_row = |id: &'static str,
                          title: &'static str,
                          desc: &'static str,
                          on: bool,
                          next: ToolBridgePermissions,
                          dimmed: bool,
                          border_top: bool| {
            let on_click = cx.listener(move |this, _, _, cx| {
                this.update_tool_permissions(next.clone(), cx);
            });
            let pill = h_flex()
                .id(id)
                .px_2p5()
                .py_1()
                .gap_1p5()
                .items_center()
                .radius_control()
                .border_1()
                .border_color(if on { c::accent() } else { c::border_strong() })
                .bg(if on { c::element_selected() } else { c::bg() })
                .when(loading, |el| el.opacity(0.55))
                .when(!loading, |el| {
                    el.cursor_pointer()
                        .hover(|s| s.bg(c::element_hover()))
                        .on_click(on_click)
                })
                .child(div().size(px(7.)).rounded_full().bg(if on {
                    c::accent()
                } else {
                    c::text_subtle()
                }))
                .child(
                    div()
                        .text_meta()
                        .font_medium()
                        .text_color(if on { c::text() } else { c::text_muted() })
                        .child(if on { "On" } else { "Off" }),
                );

            let mut row = h_flex()
                .px_3p5()
                .py_2()
                .gap_4()
                .items_center()
                .justify_between()
                .when(dimmed, |el| el.opacity(0.48))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(
                            div()
                                .text_label()
                                .font_medium()
                                .text_color(if dimmed { c::text_muted() } else { c::text() })
                                .child(title),
                        )
                        .child(
                            div()
                                .text_meta()
                                .text_color(c::text_subtle())
                                .truncate()
                                .child(desc),
                        ),
                )
                .child(pill);
            if border_top {
                row = row.border_t_1().border_color(c::border());
            }
            row
        };

        let mut root = v_flex().gap_5();

        if let Some((msg, is_err)) = self.tools_notice.clone() {
            root = root.child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .radius_control()
                    .bg(c::surface())
                    .border_1()
                    .border_color(if is_err { c::red() } else { c::green() })
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .text_meta()
                            .text_color(if is_err { c::red() } else { c::green() })
                            .child(msg),
                    )
                    .child(
                        Button::new("tools-notice-dismiss")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.tools_notice = None;
                                cx.notify();
                            })),
                    ),
            );
        }

        // Card 1: MCP Bridge Capabilities (3 labeled sub-groups)
        let mut p_enabled = perms.clone();
        p_enabled.enabled = !perms.enabled;
        let mut p_delete = perms.clone();
        p_delete.file_delete = !perms.file_delete;
        let mut p_vault = perms.clone();
        p_vault.vault_search = !perms.vault_search;
        let mut p_browser = perms.clone();
        p_browser.browser = !perms.browser;
        let mut p_shot = perms.clone();
        p_shot.native_screenshot = !perms.native_screenshot;
        let mut p_ctrl = perms.clone();
        p_ctrl.native_control = !perms.native_control;
        let mut p_swarm = perms.clone();
        p_swarm.swarm = !perms.swarm;
        let mut p_colab = perms.clone();
        p_colab.colab = !perms.colab;
        let mut p_gojo = perms.clone();
        p_gojo.gojo = !perms.gojo;
        let mut p_forge = perms.clone();
        p_forge.velum_forge = !perms.velum_forge;
        let mut p_deferred = perms.clone();
        p_deferred.deferred_tool_loading = !perms.deferred_tool_loading;

        let ui_ok = status
            .as_ref()
            .and_then(|s| s["ui_bridge_available"].as_bool())
            .unwrap_or(false);
        let forge_ok = status
            .as_ref()
            .and_then(|s| s["velum_forge_available"].as_bool())
            .unwrap_or(false);
        let caps_summary = format!(
            "Gojo: built-in · Forge 3D: {} · Browser: {} · Colab: {} · UI Bridge: {}",
            if forge_ok { "ready" } else { "setup needed" },
            if browser_ok { "ready" } else { "unavailable" },
            if colab_ok { "ready" } else { "unavailable" },
            if ui_ok { "ready" } else { "off" }
        );

        root = root.child(
            v_flex()
                .radius_surface()
                .bg(c::surface())
                .border_1()
                .border_color(c::border())
                .overflow_hidden()
                .child(
                    h_flex()
                        .px_3p5()
                        .py_2p5()
                        .gap_2()
                        .items_center()
                        .bg(c::panel())
                        .border_b_1()
                        .border_color(c::border())
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .items_center()
                                        .child(
                                            div()
                                                .text_label()
                                                .font_semibold()
                                                .text_color(c::text())
                                                .child("MCP Tool Bridge Capabilities"),
                                        )
                                        .child(
                                            h_flex()
                                                .px_2()
                                                .py_0p5()
                                                .gap_1()
                                                .rounded_full()
                                                .bg(c::bg())
                                                .border_1()
                                                .border_color(c::border())
                                                .items_center()
                                                .child(div().size(px(6.)).rounded_full().bg(
                                                    if ready { c::green() } else { c::yellow() },
                                                ))
                                                .child(
                                                    div()
                                                        .text_caption()
                                                        .text_color(if ready {
                                                            c::green()
                                                        } else {
                                                            c::yellow()
                                                        })
                                                        .child(if ready {
                                                            "Bridge Ready"
                                                        } else {
                                                            "Bridge Off"
                                                        }),
                                                ),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_meta()
                                        .text_color(c::text_subtle())
                                        .child(caps_summary),
                                ),
                        )
                        .child(
                            Button::new("tools-refresh")
                                .ghost()
                                .xsmall()
                                .icon(IconName::RefreshCw)
                                .disabled(loading)
                                .label(if loading { "Syncing…" } else { "Refresh" })
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.refresh_agent_tools(cx)),
                                ),
                        ),
                )
                // Group 1: Core Workspace
                .child(subgroup_header("CORE WORKSPACE", false))
                .child(toggle_row(
                    "mcp-enabled",
                    "MCP Bridge",
                    "Expose VelumCode's local MCP tool bridge to connected AI providers.",
                    perms.enabled,
                    p_enabled,
                    false,
                    true,
                ))
                .child(toggle_row(
                    "mcp-file-del",
                    "File Delete",
                    "Allow agents to delete files inside the workspace via MCP.",
                    perms.file_delete,
                    p_delete,
                    !master_on,
                    true,
                ))
                .child(toggle_row(
                    "mcp-vault",
                    "Vault Search",
                    "Query saved workspace memory and knowledge notes.",
                    perms.vault_search,
                    p_vault,
                    !master_on,
                    true,
                ))
                .child(toggle_row(
                    "mcp-swarm",
                    "Multi-Agent Swarm",
                    "Spawn and coordinate parallel subagent workers.",
                    perms.swarm,
                    p_swarm,
                    !master_on,
                    true,
                ))
                .child(toggle_row(
                    "mcp-deferred",
                    "Deferred Tool Loading",
                    "Keep base MCP schema lean and load heavy tools on demand via tool_search.",
                    perms.deferred_tool_loading,
                    p_deferred,
                    !master_on,
                    true,
                ))
                // Group 2: Browser & Desktop
                .child(subgroup_header("BROWSER & DESKTOP", true))
                .child(toggle_row(
                    "mcp-browser",
                    "Browser Automation",
                    "Browse and fill forms in a separate persistent Velum browser profile.",
                    perms.browser,
                    p_browser,
                    !master_on,
                    true,
                ))
                .child(toggle_row(
                    "mcp-shot",
                    "Native Screenshots",
                    "Capture selected app windows for visual inspection.",
                    perms.native_screenshot,
                    p_shot,
                    !master_on,
                    true,
                ))
                .child(toggle_row(
                    "mcp-ctrl",
                    "Desktop Control",
                    "AI pointer & background controls in supported apps (pair with Native Screenshots).",
                    perms.native_control,
                    p_ctrl,
                    !master_on,
                    true,
                ))
                // Group 3: Built-in Engines
                .child(subgroup_header("BUILT-IN ENGINES", true))
                .child(toggle_row(
                    "mcp-colab",
                    "Google Colab",
                    "Execute code on connected Colab GPU/TPU notebooks.",
                    perms.colab,
                    p_colab,
                    !master_on,
                    true,
                ))
                .child(toggle_row(
                    "mcp-gojo",
                    "Gojo Roblox Studio",
                    "Built-in Rust bridge for Luau scripts, DataModel inspection, and playtests.",
                    perms.gojo,
                    p_gojo,
                    !master_on,
                    true,
                ))
                .child(toggle_row(
                    "mcp-forge",
                    "Velum Forge 3D Engine",
                    "Built-in Blender & build123d CAD 3D generation, QA, and PBR baking.",
                    perms.velum_forge,
                    p_forge,
                    !master_on,
                    true,
                )),
        );

        // Card 2: Provider MCP Registrations
        if let Some(providers) = status
            .as_ref()
            .and_then(|s| s["providers"].as_array())
            .cloned()
        {
            root = root.child(
                v_flex()
                    .radius_surface()
                    .bg(c::surface())
                    .border_1()
                    .border_color(c::border())
                    .overflow_hidden()
                    .child(
                        div()
                            .px_3p5()
                            .py_2p5()
                            .bg(c::panel())
                            .border_b_1()
                            .border_color(c::border())
                            .child(
                                div()
                                    .text_label()
                                    .font_semibold()
                                    .text_color(c::text())
                                    .child("Provider MCP Registrations"),
                            ),
                    )
                    .children(providers.into_iter().enumerate().map(|(ix, item)| {
                        let prov: Option<Provider> =
                            serde_json::from_value(item["provider"].clone()).ok();
                        let label = prov.map(|p| p.label()).unwrap_or("Provider");
                        let installed = item["installed"].as_bool().unwrap_or(false);
                        let reg = item["registration"]
                            .as_str()
                            .unwrap_or("unknown")
                            .to_owned();
                        let can_disconnect = reg == "configured"
                            && matches!(prov, Some(Provider::Muse | Provider::Antigravity));
                        let mut row = h_flex()
                            .id(("mcp-prov", ix))
                            .px_3p5()
                            .py_2()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .w(px(120.))
                                    .text_label()
                                    .font_medium()
                                    .text_color(if installed {
                                        c::text()
                                    } else {
                                        c::text_subtle()
                                    })
                                    .child(label),
                            )
                            .child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_sm()
                                    .bg(c::bg())
                                    .border_1()
                                    .border_color(c::border())
                                    .font_family(MONO)
                                    .text_caption()
                                    .text_color(c::text_muted())
                                    .child(reg),
                            )
                            .child(div().flex_1())
                            .when(can_disconnect, |r| {
                                let p = prov.unwrap();
                                r.child(
                                    Button::new(("mcp-disconnect", ix))
                                        .ghost()
                                        .xsmall()
                                        .disabled(loading)
                                        .label("Disconnect Config")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.disconnect_mcp_provider(p, cx);
                                        })),
                                )
                            });
                        if ix > 0 {
                            row = row.border_t_1().border_color(c::border());
                        }
                        row
                    })),
            );
        }

        // Card 3: Collapsible Workspace Access & Diagnostics (collapsed by default)
        let diag_open = diagnostics_expanded();
        let access_summary = match &self.workspace_access {
            Some(a) => format!(
                "Host probe: readable={}, writable={} ({})",
                if a.readable { "yes" } else { "no" },
                match a.writable {
                    Some(true) => "yes",
                    Some(false) => "no",
                    None => "not tested",
                },
                a.path
            ),
            None => "Verify host & agent workspace read/write access or export sanitized diagnostics.".into(),
        };
        let diag_copy = self.diagnostics_json.clone();
        let mut diag_card = v_flex()
            .radius_surface()
            .bg(c::surface())
            .border_1()
            .border_color(c::border())
            .overflow_hidden()
            .child(
                h_flex()
                    .px_3p5()
                    .py_2p5()
                    .gap_2()
                    .items_center()
                    .bg(c::panel())
                    .when(diag_open, |el| el.border_b_1().border_color(c::border()))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_label()
                                    .font_semibold()
                                    .text_color(c::text())
                                    .child("Workspace Access & Diagnostics"),
                            )
                            .child(
                                div()
                                    .text_meta()
                                    .text_color(c::text_subtle())
                                    .truncate()
                                    .child(access_summary.clone()),
                            ),
                    )
                    .child(
                        Button::new("tools-gen-diag-hdr")
                            .ghost()
                            .xsmall()
                            .disabled(loading)
                            .label("Generate Diagnostics")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.generate_diagnostics_report(cx);
                            })),
                    )
                    .child(
                        Button::new("tools-toggle-diag")
                            .ghost()
                            .xsmall()
                            .icon(if diag_open {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .label(if diag_open {
                                "Hide Diagnostics"
                            } else {
                                "Show Diagnostics"
                            })
                            .on_click(cx.listener(move |_this, _, _, cx| {
                                set_diagnostics_expanded(!diag_open);
                                cx.notify();
                            })),
                    ),
            );

        if diag_open {
            diag_card = diag_card.child(
                v_flex()
                    .p_3p5()
                    .gap_2p5()
                    .child(
                        div()
                            .text_meta()
                            .text_color(c::text_subtle())
                            .child(access_summary),
                    )
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_1p5()
                            .child(
                                Button::new("tools-probe-write")
                                    .xsmall()
                                    .disabled(loading)
                                    .label("Probe Read/Write")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.run_workspace_write_probe(cx);
                                    })),
                            )
                            .child(
                                Button::new("tools-check-agent")
                                    .xsmall()
                                    .label("Test Agent Access")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.run_agent_access_check(cx);
                                    })),
                            )
                            .child(
                                Button::new("tools-gen-diag")
                                    .primary()
                                    .xsmall()
                                    .disabled(loading)
                                    .label("Generate Diagnostics")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.generate_diagnostics_report(cx);
                                    })),
                            )
                            .when_some(diag_copy, |r, json_text| {
                                r.child(
                                    Button::new("tools-copy-diag")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Copy)
                                        .label("Copy JSON")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                json_text.clone(),
                                            ));
                                            this.tools_notice = Some((
                                                "Copied sanitized diagnostics JSON to clipboard."
                                                    .into(),
                                                false,
                                            ));
                                            cx.notify();
                                        })),
                                )
                            }),
                    )
                    .when_some(self.diagnostics_json.clone(), |d, text| {
                        let preview: String = text.lines().take(28).collect::<Vec<_>>().join("\n");
                        d.child(
                            div()
                                .p_2p5()
                                .radius_control()
                                .bg(c::bg())
                                .border_1()
                                .border_color(c::border())
                                .font_family(MONO)
                                .text_meta()
                                .text_color(c::text_muted())
                                .child(preview),
                        )
                    }),
            );
        }

        root = root.child(diag_card);
        root.into_any_element()
    }

    /// Dedicated Settings tab (`SettingsCategory::Gateways`) for Omnichannel Gateways
    /// (Gmail, Outlook, Discord, Slack, Telegram) and Inbound Webhooks.
    pub(crate) fn gateways_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut root = v_flex().gap_5();

        if let Some((msg, is_err)) = self.gw_notice.clone() {
            root = root.child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .radius_control()
                    .bg(c::surface())
                    .border_1()
                    .border_color(if is_err { c::red() } else { c::green() })
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .text_meta()
                            .text_color(if is_err { c::red() } else { c::green() })
                            .child(msg),
                    )
                    .child(
                        Button::new("gw-notice-dismiss")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.gw_notice = None;
                                cx.notify();
                            })),
                    ),
            );
        }

        let crate::Backend::Ready { app, .. } = &self.backend else {
            return root
                .child(
                    div()
                        .p_4()
                        .radius_surface()
                        .bg(c::surface())
                        .border_1()
                        .border_color(c::border())
                        .text_meta()
                        .text_color(c::text_subtle())
                        .child("Agent backend is still starting…"),
                )
                .into_any_element();
        };

        let busy = gw_is_busy();
        let gw_snap = backend::gateways_snapshot(app);
        let gw_statuses = backend::gateways_statuses(app);
        let active_kind = self.gw_kind.clone();
        let kind_btn = |id: &'static str, label: &'static str, kind: backend::GatewayKind| {
            let on = active_kind == kind;
            let btn = Button::new(id).xsmall().label(label);
            let btn = if on { btn.primary() } else { btn.ghost() };
            btn.on_click(cx.listener(move |this, _, _, cx| {
                this.gw_kind = kind.clone();
                cx.notify();
            }))
        };

        // ── Card 1: Omnichannel Messaging & Email Gateways ──────────────────
        let mut top_row = h_flex()
            .flex_wrap()
            .gap_1p5()
            .items_center()
            .child(kind_btn(
                "gw-k-discord",
                "Discord",
                backend::GatewayKind::Discord,
            ))
            .child(kind_btn("gw-k-slack", "Slack", backend::GatewayKind::Slack))
            .child(kind_btn(
                "gw-k-tg",
                "Telegram",
                backend::GatewayKind::Telegram,
            ))
            .child(kind_btn("gw-k-email", "Email", backend::GatewayKind::Email));

        if active_kind != backend::GatewayKind::Email {
            top_row = top_row
                .child(
                    div()
                        .w(px(170.))
                        .radius_control()
                        .border_1()
                        .border_color(c::border_strong())
                        .bg(c::bg())
                        .px_1p5()
                        .child(Textarea::new(&self.gw_name_input).appearance(false)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(160.))
                        .radius_control()
                        .border_1()
                        .border_color(c::border_strong())
                        .bg(c::bg())
                        .px_1p5()
                        .child(Textarea::new(&self.gw_secret_input).appearance(false)),
                )
                .child(
                    Button::new("gw-add-btn")
                        .primary()
                        .xsmall()
                        .disabled(busy)
                        .label(if busy { "Working…" } else { "Add Gateway" })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.save_gateway_async(window, cx);
                        })),
                );
        }

        let mut gw_inner = v_flex().px_3p5().py_3().gap_2p5().child(top_row);

        if active_kind == backend::GatewayKind::Email {
            let provider_btn = |id: &'static str,
                                label: &'static str,
                                provider: backend::EmailProvider,
                                this: &Self| {
                let on = this.gw_email_provider == provider;
                let btn = Button::new(id).xsmall().label(label);
                let btn = if on { btn.primary() } else { btn.ghost() };
                btn.on_click(cx.listener(move |this, _, _, cx| {
                    this.gw_email_provider = provider;
                    cx.notify();
                }))
            };
            let bundled_email = backend::EmailConfig::bundled(self.gw_email_provider);
            let email_input = |input: &Entity<gpui_component::input::TextareaState>| {
                div()
                    .flex_1()
                    .radius_control()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::bg())
                    .px_1p5()
                    .child(Textarea::new(input).appearance(false))
            };
            gw_inner = gw_inner.child(
                v_flex()
                    .gap_2()
                    .p_2p5()
                    .radius_control()
                    .bg(c::bg())
                    .border_1()
                    .border_color(c::border())
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_1p5()
                            .items_center()
                            .child(provider_btn(
                                "gw-em-gmail",
                                "Gmail",
                                backend::EmailProvider::Gmail,
                                self,
                            ))
                            .child(provider_btn(
                                "gw-em-outlook",
                                "Outlook",
                                backend::EmailProvider::Outlook,
                                self,
                            ))
                            .child(
                                div()
                                    .text_caption()
                                    .text_color(c::text_muted())
                                    .child(if bundled_email.is_some() {
                                        "Sign in securely in your browser. Your account connects automatically."
                                    } else {
                                        "This build has no publisher sign-in registration. Use your own desktop OAuth app below."
                                    }),
                            ),
                    )
                    .when(bundled_email.is_none(), |panel| {
                        panel
                            .child(email_input(&self.gw_email_client_id_input))
                            .child(email_input(&self.gw_email_client_secret_input))
                    })
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                Button::new("gw-em-sign-in")
                                    .primary()
                                    .xsmall()
                                    .label(if self.gw_email_sign_in.is_some() {
                                        "Cancel sign-in"
                                    } else {
                                        "Sign in with email provider"
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(cancel) = &this.gw_email_sign_in {
                                            cancel.store(true, Ordering::Relaxed);
                                            this.gw_notice =
                                                Some(("Cancelling email sign-in…".into(), false));
                                            cx.notify();
                                            return;
                                        }
                                        let Some(app) = this.app_handle() else {
                                            return;
                                        };
                                        let email =
                                            backend::EmailConfig::bundled(this.gw_email_provider)
                                                .unwrap_or_else(|| backend::EmailConfig {
                                                    provider: this.gw_email_provider,
                                                    client_id: this
                                                        .gw_email_client_id_input
                                                        .read(cx)
                                                        .value()
                                                        .trim()
                                                        .to_string(),
                                                    client_secret: this
                                                        .gw_email_client_secret_input
                                                        .read(cx)
                                                        .value()
                                                        .trim()
                                                        .to_string(),
                                                    ..Default::default()
                                                });
                                        let cancel = std::sync::Arc::new(AtomicBool::new(false));
                                        let sign_in =
                                            match backend::EmailSignIn::start(&email, cancel.clone())
                                            {
                                                Ok(sign_in) => sign_in,
                                                Err(e) => {
                                                    this.gw_notice = Some((e.clone(), true));
                                                    this.notifications.push(Notification {
                                                        tab: None,
                                                        text: e,
                                                        error: true,
                                                    });
                                                    cx.notify();
                                                    return;
                                                }
                                            };
                                        // Pass an empty name so hidden gw_name_input text from
                                        // Discord/Slack never hijacks email auto-naming.
                                        let cfg = backend::GatewayConfig {
                                            name: String::new(),
                                            kind: backend::GatewayKind::Email,
                                            enabled: true,
                                            workspace: this.workspace_path(),
                                            email: Some(email),
                                            ..Default::default()
                                        };
                                        cx.open_url(&sign_in.url);
                                        this.gw_email_sign_in = Some(cancel.clone());
                                        this.gw_notice = Some((
                                            "Finish signing in in your browser. Velum will connect automatically."
                                                .into(),
                                            false,
                                        ));
                                        let (tx, rx) = futures::channel::oneshot::channel();
                                        std::thread::spawn(move || {
                                            let _ = tx.send(backend::finish_email_sign_in(
                                                &app, cfg, sign_in, &cancel,
                                            ));
                                        });
                                        cx.spawn(async move |this, cx| {
                                            let result = rx.await.unwrap_or_else(|_| {
                                                Err("Email sign-in stopped. Please retry.".into())
                                            });
                                            let _ = this.update(cx, |this, cx| {
                                                this.gw_email_sign_in = None;
                                                let (msg, is_err) = match result {
                                                    Ok(saved) => {
                                                        let account = saved
                                                            .email
                                                            .as_ref()
                                                            .map(|e| e.account_email.trim())
                                                            .filter(|s| !s.is_empty())
                                                            .unwrap_or(saved.name.as_str());
                                                        (
                                                            format!(
                                                                "Connected {account}. Inbox polling started."
                                                            ),
                                                            false,
                                                        )
                                                    }
                                                    Err(e) => (e, true),
                                                };
                                                this.gw_notice = Some((msg.clone(), is_err));
                                                this.notifications.push(Notification {
                                                    tab: None,
                                                    text: msg,
                                                    error: is_err,
                                                });
                                                cx.notify();
                                            });
                                        })
                                        .detach();
                                        cx.notify();
                                    })),
                            )
                            .when(self.gw_email_sign_in.is_some(), |row| {
                                row.child(
                                    div()
                                        .text_caption()
                                        .text_color(c::accent())
                                        .child("Waiting for browser OAuth callback (127.0.0.1:8400)…"),
                                )
                            }),
                    ),
            );
        }

        if gw_snap.gateways.is_empty() {
            gw_inner = gw_inner.child(
                div()
                    .py_1()
                    .text_meta()
                    .text_color(c::text_subtle())
                    .child("No gateways connected yet. Choose Discord, Slack, Telegram, or Email above to add one."),
            );
        } else {
            for (gi, gw) in gw_snap.gateways.iter().enumerate() {
                let id_inbox = gw.id.clone();
                let id_test = gw.id.clone();
                let id_del = gw.id.clone();
                let is_email_gw = gw.kind == backend::GatewayKind::Email;
                let kind_label = match (&gw.kind, &gw.email) {
                    (backend::GatewayKind::Email, Some(em)) => em.provider.label().to_string(),
                    _ => format!("{:?}", gw.kind),
                };
                let status = gw_statuses.iter().find(|s| s.id == gw.id);
                let is_running = status.is_some_and(|s| s.running);
                let last_error = status.and_then(|s| s.last_error.clone());
                gw_inner = gw_inner.child(
                    h_flex()
                        .px_2p5()
                        .py_1p5()
                        .gap_2()
                        .items_center()
                        .radius_control()
                        .bg(c::bg())
                        .border_1()
                        .border_color(c::border())
                        .child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded(px(4.))
                                .bg(c::surface())
                                .text_caption()
                                .text_color(c::accent())
                                .child(kind_label),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .child(
                                    h_flex()
                                        .gap_1p5()
                                        .items_center()
                                        .child(
                                            div()
                                                .text_meta()
                                                .text_color(c::text())
                                                .truncate()
                                                .child(format!("{} ({})", gw.name, gw.id)),
                                        )
                                        .when(is_running, |row| {
                                            row.child(
                                                div()
                                                    .px_1p5()
                                                    .py_0p5()
                                                    .rounded_full()
                                                    .bg(c::surface())
                                                    .text_caption()
                                                    .text_color(c::green())
                                                    .child("Connected"),
                                            )
                                        }),
                                )
                                .when_some(last_error, |col, err| {
                                    col.child(div().text_caption().text_color(c::red()).child(err))
                                }),
                        )
                        .when(is_email_gw, |row| {
                            row.child(
                                Button::new(("gw-inbox", gi))
                                    .primary()
                                    .xsmall()
                                    .icon(IconName::Inbox)
                                    .label("Open Inbox")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_email_inbox(Some(id_inbox.clone()), cx);
                                    })),
                            )
                        })
                        .child(
                            Button::new(("gw-test", gi))
                                .ghost()
                                .xsmall()
                                .disabled(busy)
                                .label("Test")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.test_gateway_async(id_test.clone(), cx);
                                })),
                        )
                        .child(
                            Button::new(("gw-del", gi))
                                .ghost()
                                .xsmall()
                                .disabled(busy)
                                .icon(IconName::Close)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.delete_gateway_async(id_del.clone(), cx);
                                })),
                        ),
                );
            }
        }

        let gw_card = v_flex()
            .radius_surface()
            .bg(c::surface())
            .border_1()
            .border_color(c::border())
            .overflow_hidden()
            .child(
                h_flex()
                    .px_3p5()
                    .py_2p5()
                    .gap_2()
                    .items_center()
                    .bg(c::panel())
                    .border_b_1()
                    .border_color(c::border())
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_label()
                                    .font_semibold()
                                    .text_color(c::text())
                                    .child(format!(
                                        "Omnichannel Gateways ({})",
                                        gw_snap.gateways.len()
                                    )),
                            )
                            .child(
                                div()
                                    .text_meta()
                                    .text_color(c::text_subtle())
                                    .child("Connect Gmail, Outlook, Discord, Slack, and Telegram to route messages and mirror Team Room updates."),
                            ),
                    ),
            )
            .child(gw_inner);

        root = root.child(gw_card);

        // ── Card 2: Inbound Webhooks ────────────────────────────────────────
        let active_origin = resolve_webhook_origin(self.remote_status.as_ref());
        let mut wh_inner = v_flex().px_3p5().py_3().gap_2p5();

        if let Some(origin) = &active_origin {
            wh_inner = wh_inner.child(
                h_flex()
                    .px_2p5()
                    .py_1p5()
                    .gap_2()
                    .items_center()
                    .radius_control()
                    .bg(c::bg())
                    .border_1()
                    .border_color(c::border())
                    .child(div().size(px(6.)).rounded_full().bg(c::green()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_family(MONO)
                            .text_caption()
                            .text_color(c::text_muted())
                            .truncate()
                            .child(format!("Active origin: {origin}/api/webhooks/{{id}}")),
                    ),
            );
        } else {
            wh_inner = wh_inner.child(
                h_flex()
                    .px_2p5()
                    .py_2()
                    .gap_2()
                    .items_center()
                    .flex_wrap()
                    .radius_control()
                    .bg(c::bg())
                    .border_1()
                    .border_color(c::yellow())
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .xsmall()
                            .text_color(c::yellow()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(220.))
                            .text_meta()
                            .text_color(c::text_muted())
                            .child("No Remote Access transport is active. Enable Tailscale, Cloudflare Tunnel, LAN, or USB so inbound webhooks are reachable."),
                    )
                    .child(
                        Button::new("wh-open-remote-access")
                            .primary()
                            .xsmall()
                            .icon(IconName::Globe)
                            .label("Open Remote Access")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.settings_category = SettingsCategory::RemoteAccess;
                                this.refresh_remote_status(cx);
                                this.show_view(ViewKind::Settings, cx);
                            })),
                    ),
            );
        }

        wh_inner = wh_inner.child(
            h_flex()
                .gap_2()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .radius_control()
                        .border_1()
                        .border_color(c::border_strong())
                        .bg(c::bg())
                        .px_1p5()
                        .child(Textarea::new(&self.wh_name_input).appearance(false)),
                )
                .child(
                    Button::new("wh-add-btn")
                        .xsmall()
                        .disabled(busy)
                        .label(if busy {
                            "Working…"
                        } else {
                            "+ Create Webhook Route"
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.save_webhook_async(window, cx);
                        })),
                ),
        );

        if gw_snap.webhooks.is_empty() {
            wh_inner = wh_inner.child(
                div()
                    .py_1()
                    .text_meta()
                    .text_color(c::text_subtle())
                    .child("No inbound webhook routes created yet."),
            );
        } else {
            for (wi, wh) in gw_snap.webhooks.iter().enumerate() {
                let copy_cmd = active_origin.as_ref().map(|origin| {
                    format!(
                        "curl -X POST {origin}/api/webhooks/{} -H 'Authorization: Bearer {}' -H 'Content-Type: application/json' -d '{{\"event\":\"ping\"}}'",
                        wh.id, wh.secret
                    )
                });
                let id_del = wh.id.clone();
                let copy_disabled = copy_cmd.is_none();
                wh_inner = wh_inner.child(
                    h_flex()
                        .px_2p5()
                        .py_1p5()
                        .gap_2()
                        .items_center()
                        .radius_control()
                        .bg(c::bg())
                        .border_1()
                        .border_color(c::border())
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_family(MONO)
                                .text_caption()
                                .text_color(c::text_muted())
                                .truncate()
                                .child(format!("{} · POST /api/webhooks/{}", wh.name, wh.id)),
                        )
                        .child(
                            Button::new(("wh-copy", wi))
                                .ghost()
                                .xsmall()
                                .icon(IconName::Copy)
                                .disabled(copy_disabled)
                                .tooltip(if copy_disabled {
                                    "Enable a Remote Access transport first to copy a reachable webhook URL"
                                } else {
                                    "Copy curl command with active origin & Bearer secret"
                                })
                                .label("Copy curl")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(cmd) = &copy_cmd {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            cmd.clone(),
                                        ));
                                        this.gw_notice = Some((
                                            "Copied webhook curl command with Bearer secret."
                                                .into(),
                                            false,
                                        ));
                                        cx.notify();
                                    }
                                })),
                        )
                        .child(
                            Button::new(("wh-del", wi))
                                .ghost()
                                .xsmall()
                                .disabled(busy)
                                .icon(IconName::Close)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.delete_webhook_async(id_del.clone(), cx);
                                })),
                        ),
                );
            }
        }

        let wh_card = v_flex()
            .radius_surface()
            .bg(c::surface())
            .border_1()
            .border_color(c::border())
            .overflow_hidden()
            .child(
                h_flex()
                    .px_3p5()
                    .py_2p5()
                    .gap_2()
                    .items_center()
                    .bg(c::panel())
                    .border_b_1()
                    .border_color(c::border())
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_label()
                                    .font_semibold()
                                    .text_color(c::text())
                                    .child(format!(
                                        "Inbound Webhooks ({})",
                                        gw_snap.webhooks.len()
                                    )),
                            )
                            .child(
                                div()
                                    .text_meta()
                                    .text_color(c::text_subtle())
                                    .child("Accept signed or Bearer-authenticated POST triggers into Velum Bots, Kanban, and Team Room."),
                            ),
                    ),
            )
            .child(wh_inner);

        root = root.child(wh_card);
        root.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{resolve_webhook_origin, resolve_webhook_origin_parts};

    #[test]
    fn webhook_origin_prefers_tailscale_then_tunnel_then_lan_then_usb() {
        assert_eq!(resolve_webhook_origin(None), None);
        assert_eq!(
            resolve_webhook_origin_parts(false, None, false, None, false, None, false),
            None
        );
        assert_eq!(
            resolve_webhook_origin_parts(false, None, false, None, false, None, true).as_deref(),
            Some("http://127.0.0.1:43827")
        );
        assert_eq!(
            resolve_webhook_origin_parts(
                false,
                None,
                false,
                None,
                true,
                Some("http://192.168.1.42:43828/"),
                true,
            )
            .as_deref(),
            Some("http://192.168.1.42:43828")
        );
        assert_eq!(
            resolve_webhook_origin_parts(
                false,
                None,
                true,
                Some("https://demo.trycloudflare.com/"),
                true,
                Some("http://192.168.1.42:43828"),
                true,
            )
            .as_deref(),
            Some("https://demo.trycloudflare.com")
        );
        assert_eq!(
            resolve_webhook_origin_parts(
                true,
                Some("https://workstation.tail123.ts.net/"),
                true,
                Some("https://demo.trycloudflare.com"),
                true,
                Some("http://192.168.1.42:43828"),
                true,
            )
            .as_deref(),
            Some("https://workstation.tail123.ts.net")
        );
    }
}
