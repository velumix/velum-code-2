//! Agent Tools / MCP Bridge permissions, provider MCP registrations, workspace
//! read/write access checks, and sanitized diagnostics inside Settings.
use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::Textarea,
    v_flex, Disableable as _, IconName, Sizable as _, StyledExt as _,
};

use crate::backend::{self, Provider, ToolBridgePermissions};
use crate::ui::UiStyled as _;
use crate::{palette as c, Notification, ViewKind, Workspace, MONO};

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
        let Some(app) = self.app_handle() else {
            return;
        };
        match backend::agent_tools_configure(&app, next.clone()) {
            Ok(status) => {
                self.tools_permissions = next;
                self.tools_status = Some(status);
                self.tools_notice = Some(("Saved Agent Tools / MCP permissions.".into(), false));
            }
            Err(err) => {
                self.tools_notice = Some((err, true));
            }
        }
        cx.notify();
    }

    pub(crate) fn disconnect_mcp_provider(&mut self, provider: Provider, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        match backend::agent_tools_disconnect(&app, provider) {
            Ok(status) => {
                self.tools_status = Some(status);
                self.tools_notice = Some((
                    format!("Removed Velum MCP entry for {}.", provider.label()),
                    false,
                ));
            }
            Err(err) => {
                self.tools_notice = Some((err, true));
            }
        }
        cx.notify();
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

    pub(crate) fn tools_mcp_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let perms = self.tools_permissions.clone();
        let status = self.tools_status.clone();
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

        let toggle_row = |id: &'static str,
                          title: &'static str,
                          desc: &'static str,
                          on: bool,
                          next: ToolBridgePermissions,
                          border_top: bool| {
            let mut row = h_flex()
                .px_3p5()
                .py_2p5()
                .gap_4()
                .items_center()
                .justify_between()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(
                            div()
                                .text_label()
                                .font_medium()
                                .text_color(c::text())
                                .child(title),
                        )
                        .child(div().text_meta().text_color(c::text_subtle()).child(desc)),
                )
                .child(
                    h_flex()
                        .id(id)
                        .px_2p5()
                        .py_1()
                        .gap_1p5()
                        .items_center()
                        .radius_control()
                        .border_1()
                        .border_color(if on { c::accent() } else { c::border_strong() })
                        .bg(if on { c::element_selected() } else { c::bg() })
                        .cursor_pointer()
                        .hover(|s| s.bg(c::element_hover()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.update_tool_permissions(next.clone(), cx);
                        }))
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
                        ),
                );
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

        // Card 1: MCP Bridge Capabilities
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
                                .disabled(self.tools_loading)
                                .label(if self.tools_loading {
                                    "Checking…"
                                } else {
                                    "Refresh"
                                })
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.refresh_agent_tools(cx)),
                                ),
                        ),
                )
                .child(toggle_row(
                    "mcp-enabled",
                    "MCP Bridge",
                    "Expose VelumCode's local MCP tool bridge to connected AI providers.",
                    perms.enabled,
                    p_enabled,
                    false,
                ))
                .child(toggle_row(
                    "mcp-file-del",
                    "File Delete",
                    "Allow agents to delete files inside the workspace through MCP.",
                    perms.file_delete,
                    p_delete,
                    true,
                ))
                .child(toggle_row(
                    "mcp-vault",
                    "Vault Search",
                    "Allow agents to query saved workspace memory and knowledge notes.",
                    perms.vault_search,
                    p_vault,
                    true,
                ))
                .child(toggle_row(
                    "mcp-browser",
                    "Browser Automation",
                    "Browse and fill forms in Brave (Edge/Chrome fallback) with a separate persistent Velum profile.",
                    perms.browser,
                    p_browser,
                    true,
                ))
                .child(toggle_row(
                    "mcp-swarm",
                    "Multi-Agent Swarm",
                    "Permit spawning and coordinating parallel subagent workers.",
                    perms.swarm,
                    p_swarm,
                    true,
                ))
                .child(toggle_row(
                    "mcp-colab",
                    "Google Colab",
                    "Expose connected Colab GPU/TPU notebook execution tools.",
                    perms.colab,
                    p_colab,
                    true,
                ))
                .child(toggle_row(
                    "mcp-shot",
                    "Native Screenshots",
                    "Let agents see selected app windows, including your existing Brave browser.",
                    perms.native_screenshot,
                    p_shot,
                    true,
                ))
                .child(toggle_row(
                    "mcp-ctrl",
                    "Desktop Control",
                    "Separate AI pointer and background controls in supported apps; shared mouse/keyboard takeover also available when requested. Pair with Native Screenshots.",
                    perms.native_control,
                    p_ctrl,
                    true,
                ))
                .child(toggle_row(
                    "mcp-gojo",
                    "Gojo Roblox Studio (Built-in)",
                    "Velum-native Rust bridge to Roblox Studio (auto-installed plugin, zero external processes): pull/push Luau scripts, execute Luau, inspect DataModel tree, search, playtests & snapshots.",
                    perms.gojo,
                    p_gojo,
                    true,
                ))
                .child(toggle_row(
                    "mcp-forge",
                    "Velum Forge 3D Engine (Built-in)",
                    "Built-in Blender 5.2+/5.3+ & build123d CAD MCP tools: scaffold, generate, 10-view QA, 2K Cycles PBR bake, in-place retexture & review.",
                    perms.velum_forge,
                    p_forge,
                    true,
                ))
                .child(toggle_row(
                    "mcp-deferred",
                    "Deferred Tool Loading",
                    "Keep base MCP schema lean for prompt caching; load Gojo, Forge, Browser, Colab, Native & Swarm tools on demand via tool_search.",
                    perms.deferred_tool_loading,
                    p_deferred,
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

        // Card 3: Workspace Access & Diagnostics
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
            None => "Run a probe to verify host & agent workspace read/write access.".into(),
        };
        let diag_copy = self.diagnostics_json.clone();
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
                                .child("Workspace Access & Sanitized Diagnostics"),
                        ),
                )
                .child(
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
                                        .disabled(self.tools_loading)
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
                                        .disabled(self.tools_loading)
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
                            let preview: String =
                                text.lines().take(28).collect::<Vec<_>>().join("\n");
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
                ),
        );

        // Card 4: Interactive Omnichannel Gateways & Inbound Webhooks Manager
        if let crate::Backend::Ready { app, .. } = &self.backend {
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

            let mut gw_card = v_flex()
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
                        .text_label()
                        .font_semibold()
                        .text_color(c::text())
                        .child(format!(
                            "Omnichannel Gateways ({}) & Inbound Webhooks ({})",
                            gw_snap.gateways.len(),
                            gw_snap.webhooks.len()
                        )),
                );

            let mut top_row = h_flex()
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
                            .label("Add Gateway")
                            .on_click(cx.listener(|this, _, window, cx| {
                                let Some(app) = this.app_handle() else {
                                    return;
                                };
                                let name = this.gw_name_input.read(cx).value().trim().to_string();
                                let secret =
                                    this.gw_secret_input.read(cx).value().trim().to_string();
                                let cfg = backend::GatewayConfig {
                                    name,
                                    kind: this.gw_kind.clone(),
                                    enabled: true,
                                    workspace: this.workspace_path(),
                                    secret,
                                    mirror_team_room: true,
                                    ..Default::default()
                                };
                                match backend::save_gateway(&app, cfg) {
                                    Ok(saved) => {
                                        this.gw_name_input
                                            .update(cx, |s, cx| s.set_value("", window, cx));
                                        this.gw_secret_input
                                            .update(cx, |s, cx| s.set_value("", window, cx));
                                        let msg = format!(
                                            "Saved gateway '{}' (id: {}).",
                                            saved.name, saved.id
                                        );
                                        this.gw_notice = Some((msg.clone(), false));
                                        this.tools_notice = Some((msg, false));
                                    }
                                    Err(e) => {
                                        this.gw_notice = Some((e.clone(), true));
                                        this.tools_notice = Some((e, true));
                                    }
                                }
                                cx.notify();
                            })),
                    );
            }

            let mut inner = v_flex().px_3p5().py_3().gap_2p5().child(top_row);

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
                inner = inner.child(
                    v_flex()
                        .gap_2()
                        .p_2p5()
                        .radius_control()
                        .bg(c::bg())
                        .border_1()
                        .border_color(c::border())
                        .child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .child(provider_btn("gw-em-gmail", "Gmail", backend::EmailProvider::Gmail, self))
                                .child(provider_btn("gw-em-outlook", "Outlook", backend::EmailProvider::Outlook, self))
                                .child(
                                    div()
                                        .text_caption()
                                        .text_color(c::text_muted())
                                        .child(if bundled_email.is_some() { "Sign in securely in your browser. Your account connects automatically." } else { "This build has no publisher sign-in registration. Use your own desktop OAuth app below." }),
                                ),
                        )
                        .when(bundled_email.is_none(), |panel| panel
                            .child(email_input(&self.gw_email_client_id_input))
                            .child(email_input(&self.gw_email_client_secret_input)))
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(
                                    Button::new("gw-em-sign-in")
                                        .primary()
                                        .xsmall()
                                        .label(if self.gw_email_sign_in.is_some() { "Cancel sign-in" } else { "Sign in with email provider" })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if let Some(cancel) = &this.gw_email_sign_in {
                                                cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                                                let msg = "Cancelling email sign-in…".to_string();
                                                this.gw_notice = Some((msg.clone(), false));
                                                this.tools_notice = Some((msg, false));
                                                cx.notify();
                                                return;
                                            }
                                            let Some(app) = this.app_handle() else { return; };
                                            let email = backend::EmailConfig::bundled(this.gw_email_provider).unwrap_or_else(|| backend::EmailConfig {
                                                provider: this.gw_email_provider,
                                                client_id: this.gw_email_client_id_input.read(cx).value().trim().to_string(),
                                                client_secret: this.gw_email_client_secret_input.read(cx).value().trim().to_string(),
                                                ..Default::default()
                                            });
                                            let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                                            let sign_in = match backend::EmailSignIn::start(&email, cancel.clone()) {
                                                Ok(sign_in) => sign_in,
                                                Err(e) => {
                                                    this.gw_notice = Some((e.clone(), true));
                                                    this.tools_notice = Some((e.clone(), true));
                                                    this.notifications.push(Notification {
                                                        tab: None,
                                                        text: e,
                                                        error: true,
                                                    });
                                                    cx.notify();
                                                    return;
                                                }
                                            };
                                            let cfg = backend::GatewayConfig {
                                                name: this.gw_name_input.read(cx).value().trim().to_string(),
                                                kind: backend::GatewayKind::Email,
                                                enabled: true,
                                                workspace: this.workspace_path(),
                                                email: Some(email),
                                                ..Default::default()
                                            };
                                            cx.open_url(&sign_in.url);
                                            this.gw_email_sign_in = Some(cancel.clone());
                                            let pending_msg = "Finish signing in in your browser. Velum will connect automatically.".to_string();
                                            this.gw_notice = Some((pending_msg.clone(), false));
                                            this.tools_notice = Some((pending_msg, false));
                                            let (tx, rx) = futures::channel::oneshot::channel();
                                            std::thread::spawn(move || {
                                                let _ = tx.send(backend::finish_email_sign_in(&app, cfg, sign_in, &cancel));
                                            });
                                            cx.spawn(async move |this, cx| {
                                                let result = rx.await.unwrap_or_else(|_| Err("Email sign-in stopped. Please retry.".into()));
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
                                                    this.tools_notice = Some((msg.clone(), is_err));
                                                    this.notifications.push(Notification {
                                                        tab: None,
                                                        text: msg,
                                                        error: is_err,
                                                    });
                                                    cx.notify();
                                                });
                                            }).detach();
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

            if let Some((msg, is_err)) = self.gw_notice.clone() {
                inner = inner.child(
                    h_flex()
                        .px_2p5()
                        .py_1p5()
                        .gap_2()
                        .radius_control()
                        .bg(c::bg())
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
                inner = inner.child(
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
                                .label("Test")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(app) = this.app_handle() {
                                        match backend::test_gateway(
                                            &app,
                                            &id_test,
                                            "VelumCode 2.0 gateway test ping — connection healthy.",
                                        ) {
                                            Ok(()) => {
                                                let msg = "Test message delivered.".to_string();
                                                this.gw_notice = Some((msg.clone(), false));
                                                this.tools_notice = Some((msg, false));
                                            }
                                            Err(e) => {
                                                this.gw_notice = Some((e.clone(), true));
                                                this.tools_notice = Some((e, true));
                                            }
                                        }
                                        cx.notify();
                                    }
                                })),
                        )
                        .child(
                            Button::new(("gw-del", gi))
                                .ghost()
                                .xsmall()
                                .icon(IconName::Close)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(app) = this.app_handle() {
                                        let _ = backend::delete_gateway(&app, &id_del);
                                        cx.notify();
                                    }
                                })),
                        ),
                );
            }

            // Inbound Webhooks creator + list
            inner = inner.child(
                h_flex()
                    .pt_2()
                    .border_t_1()
                    .border_color(c::border())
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
                            .label("+ Create Webhook Route")
                            .on_click(cx.listener(|this, _, window, cx| {
                                let Some(app) = this.app_handle() else {
                                    return;
                                };
                                let name = this.wh_name_input.read(cx).value().trim().to_string();
                                let route = backend::WebhookRoute {
                                    name,
                                    workspace: this.workspace_path(),
                                    ..Default::default()
                                };
                                match backend::save_webhook(&app, route) {
                                    Ok(saved) => {
                                        this.wh_name_input.update(cx, |s, cx| s.set_value("", window, cx));
                                        this.tools_notice = Some((
                                            format!(
                                                "Created webhook POST /api/webhooks/{} (Bearer {}).",
                                                saved.id, saved.secret
                                            ),
                                            false,
                                        ));
                                    }
                                    Err(e) => this.tools_notice = Some((e, true)),
                                }
                                cx.notify();
                            })),
                    ),
            );

            for (wi, wh) in gw_snap.webhooks.iter().enumerate() {
                let copy_cmd = format!(
                    "curl -X POST http://127.0.0.1/api/webhooks/{} -H 'Authorization: Bearer {}' -H 'Content-Type: application/json' -d '{{\"event\":\"ping\"}}'",
                    wh.id, wh.secret
                );
                let id_del = wh.id.clone();
                inner = inner.child(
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
                                .child(format!("{} · POST /api/webhooks/{}", wh.name, wh.id)),
                        )
                        .child(
                            Button::new(("wh-copy", wi))
                                .ghost()
                                .xsmall()
                                .icon(IconName::Copy)
                                .label("Copy curl")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        copy_cmd.clone(),
                                    ));
                                    this.tools_notice = Some((
                                        "Copied webhook curl command with Bearer secret.".into(),
                                        false,
                                    ));
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new(("wh-del", wi))
                                .ghost()
                                .xsmall()
                                .icon(IconName::Close)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(app) = this.app_handle() {
                                        let _ = backend::delete_webhook(&app, &id_del);
                                        cx.notify();
                                    }
                                })),
                        ),
                );
            }

            gw_card = gw_card.child(inner);
            root = root.child(gw_card);
        }

        root.into_any_element()
    }
}
