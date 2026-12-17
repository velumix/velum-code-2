//! VS Code Extension Host UI bridge & Google Colab / Jupyter Kernel Picker.
//!
//! Connects `ExtHostManager` events (`QuickPick`, `InputBox`, `Message`,
//! `openExternal`, live status bar CCU items, and streamed Jupyter cell outputs)
//! directly to `NotebookPanel` and floating GPUI overlays.
#[cfg(not(windows))]
use std::process::Command;

use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::Textarea,
    v_flex, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
};
use serde_json::json;

use crate::ext_host::{ExtHostEvent, ExtJupyterCommand, ExtJupyterServer, QuickPickItemData};
use crate::extensions;
use crate::jupyter::{JupyterServerInfo, KernelSource};
use crate::notebook::NotebookEvent;
use crate::palette as c;
use crate::ui::UiStyled as _;
use crate::{Notification, ViewKind, Workspace};

#[derive(Clone)]
pub(crate) struct ExtQuickPickState {
    pub id: u64,
    pub title: String,
    pub placeholder: String,
    pub can_pick_many: bool,
    pub selected_indices: Vec<usize>,
    pub items: Vec<QuickPickItemData>,
}

#[derive(Clone)]
pub(crate) struct ExtInputBoxState {
    pub id: u64,
    pub title: String,
    pub prompt: String,
    pub placeholder: String,
    pub password: bool,
}

#[derive(Clone)]
pub(crate) struct ExtMessageState {
    pub id: u64,
    pub level: String,
    pub message: String,
    pub detail: String,
    pub actions: Vec<String>,
}

pub(crate) fn is_allowed_external_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("mailto:")
}

pub(crate) fn open_external_url(url: &str) -> bool {
    let trimmed = url.trim();
    if !is_allowed_external_url(trimmed) {
        return false;
    }
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows::core::{w, PCWSTR};
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        let wide: Vec<u16> = OsStr::new(trimmed)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // ShellExecuteW passes the URL directly to the OS URL handler without
        // invoking cmd.exe, preserving '&', '%', and other OAuth query characters.
        let result = unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                PCWSTR(wide.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        (result.0 as isize) > 32
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open").arg(trimmed).spawn().is_ok()
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open").arg(trimmed).spawn().is_ok()
    }
}

impl Workspace {
    pub(crate) fn has_google_colab_installed(&self) -> bool {
        self.installed_extensions
            .iter()
            .any(|e| e.can_activate_runtime() && extensions::is_google_colab_id(&e.id))
    }

    pub(crate) fn colab_badge(&self, cx: &App) -> Option<String> {
        let srv_count = self.kernel_listing.servers.len();
        if srv_count > 0 {
            return Some(srv_count.to_string());
        }
        if self.notebook.read(cx).active_server_label().is_some() {
            return Some("1".into());
        }
        None
    }

    pub(crate) fn refresh_colab_hub(&mut self, cx: &mut Context<Self>) {
        self.kernel_picker_loading = true;
        self.kernel_picker_error = None;
        self.refresh_file_index(cx);
        self.refresh_kernel_listing(cx);
    }

    pub(crate) fn open_colab_in_split_preview(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.view = ViewKind::Editor;
        self.preview_open = true;
        self.preview.update(cx, |p, cx| {
            p.set_obscured(false, cx);
            p.open_web("https://colab.research.google.com".into(), window, cx);
        });
        cx.notify();
    }

    pub(crate) fn connect_colab_direct_url(&mut self, cx: &mut Context<Self>) {
        let raw = self.colab_url_input.read(cx).value().trim().to_owned();
        if raw.is_empty() {
            return;
        }
        self.notebook
            .update(cx, |nb, cx| nb.connect_direct_url(raw, cx));
        self.notifications.push(Notification {
            tab: None,
            text: "Connecting to Jupyter / Colab runtime URL…".into(),
            error: false,
        });
        cx.notify();
    }

    pub(crate) fn create_new_colab_notebook(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = std::path::PathBuf::from(self.workspace_path());
        let dest = next_colab_notebook_path(&root);
        let starter = starter_colab_notebook_json();
        match std::fs::write(&dest, starter.as_bytes()) {
            Ok(()) => {
                self.explorer.update(cx, |e, cx| e.refresh(cx));
                self.refresh_file_index(cx);
                self.open_in_editor(dest.clone(), None, None, window, cx);
                self.notifications.push(Notification {
                    tab: None,
                    text: format!(
                        "Created Colab notebook {}",
                        dest.file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("colab_notebook.ipynb")
                    ),
                    error: false,
                });
            }
            Err(err) => {
                self.notifications.push(Notification {
                    tab: None,
                    text: format!("Couldn't create Colab notebook: {err}"),
                    error: true,
                });
            }
        }
        cx.notify();
    }

    /// Activates all enabled, explicitly approved Open VSX extensions that ship a Node.js `"main"` entrypoint.
    pub(crate) fn activate_runtime_extensions(&mut self, cx: &mut Context<Self>) {
        let candidates: Vec<(String, String, Option<String>)> = self
            .installed_extensions
            .iter()
            .filter(|e| e.can_activate_runtime())
            .map(|e| (e.id.clone(), e.install_dir.clone(), e.main_entry.clone()))
            .collect();
        for (id, dir, main) in candidates {
            let rx = self.ext_host.activate_extension(id.clone(), dir, main);
            cx.spawn(async move |this, cx| {
                let Ok(res) = rx.await else {
                    return;
                };
                if let Err(err) = res {
                    let _ = this.update(cx, |this, cx| {
                        this.notifications.push(Notification {
                            tab: None,
                            text: format!("Extension {id} failed to activate: {err}"),
                            error: true,
                        });
                        cx.notify();
                    });
                }
            })
            .detach();
        }
    }

    pub(crate) fn handle_notebook_event(
        &mut self,
        event: &NotebookEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            NotebookEvent::OpenRawJson(path) => {
                self.view = ViewKind::Editor;
                self.active_editor().update(cx, |e, cx| {
                    e.open_file(path.clone(), None, None, window, cx)
                });
                cx.notify();
            }
            NotebookEvent::RequestKernelPicker => {
                self.open_kernel_picker(window, cx);
            }
            NotebookEvent::ExecuteViaExtension {
                server,
                cell_id,
                code,
            } => {
                if let KernelSource::Extension {
                    collection_id,
                    server_id,
                } = &server.source
                {
                    self.ext_host.execute_jupyter_cell(
                        collection_id.clone(),
                        server_id.clone(),
                        cell_id.clone(),
                        code.clone(),
                    );
                }
            }
            NotebookEvent::InterruptViaExtension(server) => {
                if let KernelSource::Extension {
                    collection_id,
                    server_id,
                } = &server.source
                {
                    self.ext_host
                        .interrupt_jupyter(collection_id.clone(), server_id.clone());
                }
            }
            NotebookEvent::RestartViaExtension(server) => {
                if let KernelSource::Extension {
                    collection_id,
                    server_id,
                } = &server.source
                {
                    let rx = self
                        .ext_host
                        .restart_jupyter(collection_id.clone(), server_id.clone());
                    cx.spawn(async move |this, cx| {
                        if let Ok(Err(err)) = rx.await {
                            let _ = this.update(cx, |this, cx| {
                                this.notifications.push(Notification {
                                    tab: None,
                                    text: format!("Kernel restart failed: {err}"),
                                    error: true,
                                });
                                cx.notify();
                            });
                        }
                    })
                    .detach();
                }
            }
            NotebookEvent::Saved(path) => {
                self.notifications.push(Notification {
                    tab: None,
                    text: format!("Saved notebook {}", path.display()),
                    error: false,
                });
                cx.notify();
            }
            NotebookEvent::Notice { text, error } => {
                self.notifications.push(Notification {
                    tab: None,
                    text: text.clone(),
                    error: *error,
                });
                cx.notify();
            }
        }
    }

    pub(crate) fn handle_ext_host_event(
        &mut self,
        event: ExtHostEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            ExtHostEvent::QuickPickRequest {
                id,
                title,
                placeholder,
                can_pick_many,
                items,
            } => {
                if let Some(prev) = self.ext_quick_pick.take() {
                    self.ext_host
                        .reply_ui(prev.id, json!({ "cancelled": true }));
                }
                self.modal_selected_index = 0;
                self.ext_quick_pick = Some(ExtQuickPickState {
                    id,
                    title,
                    placeholder,
                    can_pick_many,
                    selected_indices: Vec::new(),
                    items,
                });
                cx.notify();
            }
            ExtHostEvent::InputBoxRequest {
                id,
                title,
                prompt,
                placeholder,
                value,
                password,
            } => {
                if let Some(prev) = self.ext_input_box.take() {
                    self.ext_host
                        .reply_ui(prev.id, json!({ "cancelled": true }));
                }
                self.ext_input_box = Some(ExtInputBoxState {
                    id,
                    title,
                    prompt,
                    placeholder,
                    password,
                });
                self.ext_input_field.update(cx, |s, cx| {
                    s.set_value(value, window, cx);
                    s.focus(window, cx);
                });
                cx.notify();
            }
            ExtHostEvent::MessageRequest {
                id,
                level,
                message,
                detail,
                actions,
            } => {
                if actions.is_empty() {
                    self.ext_host.reply_ui(id, json!({ "actionIndex": null }));
                    self.notifications.push(Notification {
                        tab: None,
                        text: message,
                        error: level == "error",
                    });
                } else {
                    if let Some(prev) = self.ext_message.take() {
                        self.ext_host
                            .reply_ui(prev.id, json!({ "actionIndex": null }));
                    }
                    self.ext_message = Some(ExtMessageState {
                        id,
                        level,
                        message,
                        detail,
                        actions,
                    });
                }
                cx.notify();
            }
            ExtHostEvent::OpenExternal { id, url } => {
                let opened = open_external_url(&url);
                self.ext_host.reply_ui(id, json!({ "opened": opened }));
            }
            ExtHostEvent::WebviewPanelRequest {
                id,
                panel_id,
                view_type,
                title,
            } => {
                self.ext_webview_panel = Some(panel_id.clone());
                self.view = crate::ViewKind::Editor;
                self.preview_open = true;
                self.notifications.push(Notification {
                    tab: None,
                    text: format!("Extension webview opened: {title} ({view_type})"),
                    error: false,
                });
                self.ext_host.reply_ui(id, json!({ "panelId": panel_id }));
                cx.notify();
            }
            ExtHostEvent::WebviewPanelContent { panel_id, html } => {
                if self.ext_webview_panel.as_deref() == Some(panel_id.as_str()) {
                    self.view = crate::ViewKind::Editor;
                    self.preview_open = true;
                    self.preview
                        .update(cx, |p, cx| p.open_web_html(html, window, cx));
                }
            }
            ExtHostEvent::WebviewPanelPostMessage { panel_id, message } => {
                if self.ext_webview_panel.as_deref() == Some(panel_id.as_str()) {
                    self.preview
                        .update(cx, |p, _cx| p.post_webview_message(&message));
                }
            }
            ExtHostEvent::WebviewPanelReveal { panel_id } => {
                if self.ext_webview_panel.as_deref() == Some(panel_id.as_str()) {
                    self.view = crate::ViewKind::Editor;
                    self.preview_open = true;
                    cx.notify();
                }
            }
            ExtHostEvent::WebviewPanelDispose { panel_id } => {
                if self.ext_webview_panel.as_deref() == Some(panel_id.as_str()) {
                    self.ext_webview_panel = None;
                    self.preview_open = false;
                    cx.notify();
                }
            }
            ExtHostEvent::Progress { title, active } => {
                self.ext_progress = if active && !title.is_empty() {
                    Some(title)
                } else {
                    None
                };
                cx.notify();
            }
            ExtHostEvent::StatusBarUpdate(items) => {
                self.ext_status_items = items;
                cx.notify();
            }
            ExtHostEvent::JupyterCellEvent { cell_id, event } => {
                self.notebook
                    .update(cx, |nb, cx| nb.apply_extension_event(&cell_id, event, cx));
            }
            ExtHostEvent::CommandsChanged(cmds) => {
                self.ext_commands = cmds;
                cx.notify();
            }
            ExtHostEvent::Log {
                level,
                channel,
                message,
            } => {
                if level == "error" {
                    self.notifications.push(Notification {
                        tab: None,
                        text: format!("[{channel}] {message}"),
                        error: true,
                    });
                    cx.notify();
                }
            }
        }
    }

    pub(crate) fn open_kernel_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_all_overlays(window, cx);
        self.kernel_picker_open = true;
        self.kernel_picker_loading = true;
        self.kernel_picker_error = None;
        cx.notify();
        self.refresh_kernel_listing(cx);
    }

    fn refresh_kernel_listing(&mut self, cx: &mut Context<Self>) {
        let runtime_exts: Vec<(String, String, Option<String>)> = self
            .installed_extensions
            .iter()
            .filter(|e| e.can_activate_runtime())
            .map(|e| (e.id.clone(), e.install_dir.clone(), e.main_entry.clone()))
            .collect();
        let host = self.ext_host.clone();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            for (id, dir, main) in runtime_exts {
                let act = host.activate_extension(id, dir, main);
                let _ = futures::executor::block_on(act);
            }
            let list = futures::executor::block_on(host.list_jupyter())
                .unwrap_or_else(|_| Err("Extension host disconnected".into()));
            let _ = tx.send(list);
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.kernel_picker_loading = false;
                match res {
                    Ok(listing) => {
                        this.colab_mcp
                            .sync_known_server_count(listing.servers.len());
                        this.kernel_listing = listing;
                        this.kernel_picker_error = None;
                    }
                    Err(err) => {
                        this.kernel_picker_error = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn install_google_colab_now(&mut self, cx: &mut Context<Self>) {
        if self.kernel_picker_loading {
            return;
        }
        self.kernel_picker_loading = true;
        self.kernel_picker_error = None;
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let res = extensions::fetch_google_colab_item()
                .and_then(|item| extensions::install_marketplace_item(&item));
            let _ = tx.send(res);
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| match res {
                Ok((installed, list)) => {
                    this.installed_extensions = list;
                    if !installed.enabled && installed.main_entry.is_some() {
                        this.kernel_picker_loading = false;
                        this.notifications.push(Notification {
                            tab: None,
                            text: format!(
                                "Installed {} v{} (disabled). Open Extensions → Installed to review the runtime warning and enable it.",
                                installed.name, installed.version
                            ),
                            error: false,
                        });
                        cx.notify();
                    } else {
                        this.notifications.push(Notification {
                            tab: None,
                            text: format!(
                                "Installed {} v{} from Open VSX.",
                                installed.name, installed.version
                            ),
                            error: false,
                        });
                        this.refresh_kernel_listing(cx);
                    }
                }
                Err(err) => {
                    this.kernel_picker_loading = false;
                    this.kernel_picker_error = Some(err);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn update_colab_guardrails(
        &mut self,
        mutate: impl FnOnce(&mut crate::colab_mcp::ColabGuardrailsConfig),
        cx: &mut Context<Self>,
    ) {
        let mut cfg = self.colab_mcp.config();
        mutate(&mut cfg);
        self.colab_mcp.set_config(cfg);
        self.save_shell_preferences();
        cx.notify();
    }

    pub(crate) fn terminate_colab_server(&mut self, srv: ExtJupyterServer, cx: &mut Context<Self>) {
        if self.colab_stopping {
            return;
        }
        self.colab_stopping = true;
        self.ext_progress = Some(format!("Terminating {}…", srv.label));
        cx.notify();

        let bridge = self.colab_mcp.clone();
        let target_id = srv.id.clone();
        let target_label = srv.label.clone();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let res = bridge.terminate_server_blocking(&target_id);
            let _ = tx.send(res);
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.colab_stopping = false;
                this.ext_progress = None;
                match res {
                    Ok(_) => {
                        this.notebook.update(cx, |nb, cx| nb.disconnect_kernel(cx));
                        this.toast(
                            format!("Terminated \"{target_label}\" — billing stopped"),
                            crate::workspace::ToastKind::Success,
                            cx,
                        );
                        this.notifications.push(Notification {
                            tab: None,
                            text: format!(
                                "Terminated Colab runtime \"{target_label}\" — billing stopped."
                            ),
                            error: false,
                        });
                        this.refresh_kernel_listing(cx);
                    }
                    Err(err) => {
                        this.toast(
                            format!("Couldn't terminate \"{target_label}\": {err}"),
                            crate::workspace::ToastKind::Error,
                            cx,
                        );
                        this.notifications.push(Notification {
                            tab: None,
                            text: format!(
                                "Couldn't terminate Colab runtime \"{target_label}\": {err}"
                            ),
                            error: true,
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn terminate_all_colab_servers(&mut self, cx: &mut Context<Self>) {
        if self.colab_stopping {
            return;
        }
        self.colab_stopping = true;
        self.ext_progress = Some("Stopping all Colab runtimes…".into());
        cx.notify();

        let bridge = self.colab_mcp.clone();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let res = bridge.terminate_all_servers_blocking();
            let _ = tx.send(res);
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.colab_stopping = false;
                this.ext_progress = None;
                match res {
                    Ok(val) => {
                        let count = val
                            .get("terminated_count")
                            .and_then(serde_json::Value::as_u64)
                            .unwrap_or(0);
                        this.notebook.update(cx, |nb, cx| nb.disconnect_kernel(cx));
                        let msg = if count == 0 {
                            "No active Colab runtimes to stop.".to_owned()
                        } else {
                            format!("Stopped {count} Colab runtime(s) — billing halted.")
                        };
                        this.toast(msg.clone(), crate::workspace::ToastKind::Success, cx);
                        this.notifications.push(Notification {
                            tab: None,
                            text: msg,
                            error: false,
                        });
                        this.refresh_kernel_listing(cx);
                    }
                    Err(err) => {
                        this.toast(
                            format!("Couldn't stop Colab runtimes: {err}"),
                            crate::workspace::ToastKind::Error,
                            cx,
                        );
                        this.notifications.push(Notification {
                            tab: None,
                            text: format!("Couldn't stop Colab runtimes: {err}"),
                            error: true,
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn select_extension_server(&mut self, srv: ExtJupyterServer, cx: &mut Context<Self>) {
        self.colab_mcp
            .set_active_server(srv.collection_id.clone(), srv.id.clone());
        let info = JupyterServerInfo {
            label: format!("{}: {}", srv.collection_label, srv.label),
            base_url: String::new(),
            token: String::new(),
            headers: Vec::new(),
            source: KernelSource::Extension {
                collection_id: srv.collection_id,
                server_id: srv.id,
            },
        };
        self.kernel_picker_open = false;
        self.notebook
            .update(cx, |nb, cx| nb.set_extension_server(info, cx));
        cx.notify();
    }

    fn run_extension_jupyter_cmd(&mut self, cmd: ExtJupyterCommand, cx: &mut Context<Self>) {
        self.kernel_picker_open = false;
        self.ext_progress = Some(format!("{}: {}…", cmd.collection_label, cmd.clean_label));
        cx.notify();

        let rx = self
            .ext_host
            .run_jupyter_command(cmd.collection_id, cmd.label);
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.ext_progress = None;
                match res {
                    Ok(Some(srv)) => {
                        this.select_extension_server(srv, cx);
                    }
                    Ok(None) => {}
                    Err(err) => {
                        this.toast(
                            format!("Colab / Jupyter command failed: {err}"),
                            crate::workspace::ToastKind::Error,
                            cx,
                        );
                        this.notifications.push(Notification {
                            tab: None,
                            text: format!("Colab / Jupyter command failed: {err}"),
                            error: true,
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn cancel_ext_host_modals(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Always dismiss the notebook kernel picker alongside the top-most
        // visible extension modal (matching `render_ext_host_overlays`
        // priority) so queued/hidden extension prompts are not silently
        // rejected while `kernel_picker_open` never gets stuck open.
        self.kernel_picker_open = false;
        if let Some(qp) = self.ext_quick_pick.take() {
            self.ext_host.reply_ui(qp.id, json!({ "cancelled": true }));
        } else if let Some(ib) = self.ext_input_box.take() {
            self.ext_input_field
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.ext_host.reply_ui(ib.id, json!({ "cancelled": true }));
        } else if let Some(msg) = self.ext_message.take() {
            self.ext_host
                .reply_ui(msg.id, json!({ "actionIndex": null }));
        }
        cx.notify();
    }

    pub(crate) fn submit_ext_input_box(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ib) = self.ext_input_box.take() else {
            return;
        };
        let value = self.ext_input_field.read(cx).value().to_string();
        self.ext_input_field
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.ext_host
            .reply_ui(ib.id, json!({ "cancelled": false, "value": value }));
        cx.notify();
    }

    pub(crate) fn render_ext_host_overlays(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(qp) = &self.ext_quick_pick {
            return self.render_ext_quick_pick(qp, cx);
        }
        if let Some(ib) = &self.ext_input_box {
            return self.render_ext_input_box(ib, cx);
        }
        if let Some(msg) = &self.ext_message {
            return self.render_ext_message(msg, cx);
        }
        if self.kernel_picker_open {
            return self.render_kernel_picker(cx);
        }
        div().into_any_element()
    }

    fn render_kernel_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        let has_colab = self.has_google_colab_installed();
        let servers = self.kernel_listing.servers.clone();
        let commands = self.kernel_listing.commands.clone();
        let err = self.kernel_picker_error.clone();

        div()
            .absolute()
            .inset_0()
            .flex()
            .items_start()
            .justify_center()
            .pt(px(56.))
            .bg(c::overlay())
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.kernel_picker_open = false;
                    cx.notify();
                }),
            )
            .child(
                v_flex()
                    .w(px(520.))
                    .max_h(px(460.))
                    .radius_surface()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::elevated())
                    .shadow_lg()
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        h_flex()
                            .px_3()
                            .py_2()
                            .border_b_1()
                            .border_color(c::border())
                            .gap_2()
                            .child(Icon::new(IconName::Cpu).small().text_color(c::accent()))
                            .child(
                                div()
                                    .flex_1()
                                    .text_body()
                                    .font_semibold()
                                    .text_color(c::text())
                                    .child("Select Notebook Kernel (Google Colab / Jupyter)"),
                            )
                            .child(
                                Button::new("kp-refresh")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::RefreshCw)
                                    .disabled(self.kernel_picker_loading)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.kernel_picker_loading = true;
                                        cx.notify();
                                        this.refresh_kernel_listing(cx);
                                    })),
                            )
                            .child(
                                Button::new("kp-close")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Close)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.kernel_picker_open = false;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        v_flex()
                            .id("kp-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .p_2()
                            .gap_1p5()
                            .when(!has_colab, |d| {
                                d.child(
                                    h_flex()
                                        .p_2p5()
                                        .gap_2()
                                        .radius_control()
                                        .border_1()
                                        .border_color(c::accent())
                                        .bg(c::editor_dark())
                                        .child(
                                            v_flex()
                                                .flex_1()
                                                .gap_0p5()
                                                .child(
                                                    div()
                                                        .text_meta()
                                                        .font_semibold()
                                                        .text_color(c::text())
                                                        .child("Google Colab Extension (Open VSX)"),
                                                )
                                                .child(
                                                    div()
                                                        .text_meta()
                                                        .text_color(c::text_muted())
                                                        .child("Install Google.colab .vsix for Colab GPUs & TPUs."),
                                                ),
                                        )
                                        .child(
                                            Button::new("kp-install-colab")
                                                .primary()
                                                .small()
                                                .label("Install Colab")
                                                .disabled(self.kernel_picker_loading)
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.install_google_colab_now(cx);
                                                })),
                                        ),
                                )
                            })
                            .when(self.kernel_picker_loading, |d| {
                                d.child(
                                    div()
                                        .p_2()
                                        .text_meta()
                                        .text_color(c::accent())
                                        .child("Loading Jupyter & Colab providers…"),
                                )
                            })
                            .when_some(err, |d, msg| {
                                d.child(
                                    div()
                                        .p_2()
                                        .radius_control()
                                        .bg(c::red().opacity(0.08))
                                        .text_meta()
                                        .text_color(c::red())
                                        .child(msg),
                                )
                            })
                            .when(!servers.is_empty(), |d| {
                                d.child(
                                    div()
                                        .px_2()
                                        .pt_1()
                                        .text_meta()
                                        .font_semibold()
                                        .text_color(c::text_subtle())
                                        .child("ASSIGNED SERVERS"),
                                )
                                .children(servers.into_iter().enumerate().map(|(ix, srv)| {
                                    let click_srv = srv.clone();
                                    h_flex()
                                        .id(("kp-srv", ix))
                                        .px_2p5()
                                        .py_1p5()
                                        .gap_2()
                                        .radius_control()
                                        .cursor_pointer()
                                        .hover(|s| s.bg(c::element_hover()))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.select_extension_server(click_srv.clone(), cx);
                                        }))
                                        .child(
                                            div().size(px(7.)).rounded_full().bg(c::green()),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .text_meta()
                                                .text_color(c::text())
                                                .child(srv.label),
                                        )
                                        .child(
                                            div()
                                                .text_meta()
                                                .text_color(c::text_subtle())
                                                .child(srv.collection_label),
                                        )
                                }))
                            })
                            .when(!commands.is_empty(), |d| {
                                d.child(
                                    div()
                                        .px_2()
                                        .pt_1()
                                        .text_meta()
                                        .font_semibold()
                                        .text_color(c::text_subtle())
                                        .child("COLAB & EXTENSION ACTIONS"),
                                )
                                .children(commands.into_iter().enumerate().map(|(ix, cmd)| {
                                    let click_cmd = cmd.clone();
                                    h_flex()
                                        .id(("kp-cmd", ix))
                                        .px_2p5()
                                        .py_1p5()
                                        .gap_2()
                                        .radius_control()
                                        .cursor_pointer()
                                        .hover(|s| s.bg(c::element_hover()))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.run_extension_jupyter_cmd(click_cmd.clone(), cx);
                                        }))
                                        .child(
                                            Icon::new(IconName::ChevronRight)
                                                .xsmall()
                                                .text_color(c::accent()),
                                        )
                                        .child(
                                            v_flex()
                                                .flex_1()
                                                .child(
                                                    div()
                                                        .text_meta()
                                                        .text_color(c::text())
                                                        .child(cmd.clean_label),
                                                )
                                                .when(!cmd.description.is_empty(), |col| {
                                                    col.child(
                                                        div()
                                                            .text_meta()
                                                            .text_color(c::text_subtle())
                                                            .child(cmd.description),
                                                    )
                                                }),
                                        )
                                        .child(
                                            div()
                                                .text_meta()
                                                .text_color(c::text_subtle())
                                                .child(cmd.collection_label),
                                        )
                                }))
                            }),
                    ),
            )
            .into_any_element()
    }

    fn render_ext_quick_pick(&self, qp: &ExtQuickPickState, cx: &mut Context<Self>) -> AnyElement {
        let req_id = qp.id;
        let title = if qp.title.is_empty() {
            "Extension Quick Pick".to_owned()
        } else {
            qp.title.clone()
        };
        let placeholder = qp.placeholder.clone();
        let items = qp.items.clone();
        let selectable_count = items.iter().filter(|item| !item.separator).count();
        let selected_pos = if selectable_count == 0 {
            0
        } else {
            self.modal_selected_index.min(selectable_count - 1)
        };
        let mut cursor = 0usize;
        let rows: Vec<AnyElement> = items
            .into_iter()
            .map(|item| {
                if item.separator {
                    return div()
                        .px_2()
                        .pt_1p5()
                        .pb_0p5()
                        .text_meta()
                        .font_semibold()
                        .text_color(c::text_subtle())
                        .child(item.label)
                        .into_any_element();
                }
                let is_sel = cursor == selected_pos;
                cursor += 1;
                let idx = item.index;
                let can_many = qp.can_pick_many;
                let checked = can_many && qp.selected_indices.contains(&idx);
                h_flex()
                    .id(("ext-qp-item", idx))
                    .px_2p5()
                    .py_1p5()
                    .gap_2()
                    .radius_control()
                    .cursor_pointer()
                    .when(is_sel || checked, |d| d.bg(c::element_selected()))
                    .when(!is_sel && !checked, |d| {
                        d.hover(|s| s.bg(c::element_hover()))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if can_many {
                            if let Some(state) = this.ext_quick_pick.as_mut() {
                                if let Some(pos) =
                                    state.selected_indices.iter().position(|&v| v == idx)
                                {
                                    state.selected_indices.remove(pos);
                                } else {
                                    state.selected_indices.push(idx);
                                }
                            }
                            cx.notify();
                            return;
                        }
                        this.ext_quick_pick = None;
                        this.modal_selected_index = 0;
                        this.ext_host
                            .reply_ui(req_id, json!({ "cancelled": false, "index": idx }));
                        this.restore_primary_focus(window, cx);
                        cx.notify();
                    }))
                    .when(can_many, |row| {
                        row.child(
                            div()
                                .w(px(14.))
                                .text_meta()
                                .text_color(if checked {
                                    c::accent()
                                } else {
                                    c::text_subtle()
                                })
                                .child(if checked { "☑" } else { "☐" }),
                        )
                    })
                    .child(
                        v_flex()
                            .flex_1()
                            .child(div().text_meta().text_color(c::text()).child(item.label))
                            .when(!item.detail.is_empty(), |col| {
                                col.child(
                                    div()
                                        .text_meta()
                                        .text_color(c::text_subtle())
                                        .child(item.detail),
                                )
                            }),
                    )
                    .when(!item.description.is_empty(), |row| {
                        row.child(
                            div()
                                .text_meta()
                                .text_color(c::text_muted())
                                .child(item.description),
                        )
                    })
                    .into_any_element()
            })
            .collect();

        div()
            .absolute()
            .inset_0()
            .flex()
            .items_start()
            .justify_center()
            .pt(px(56.))
            .bg(c::overlay())
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.cancel_ext_host_modals(window, cx);
                    this.restore_primary_focus(window, cx);
                }),
            )
            .child(
                v_flex()
                    .w(px(520.))
                    .max_h(px(440.))
                    .radius_surface()
                    .border_1()
                    .border_color(c::accent())
                    .bg(c::elevated())
                    .shadow_lg()
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        h_flex()
                            .px_3()
                            .py_2()
                            .border_b_1()
                            .border_color(c::border())
                            .gap_2()
                            .child(
                                v_flex()
                                    .flex_1()
                                    .child(
                                        div()
                                            .text_body()
                                            .font_semibold()
                                            .text_color(c::text())
                                            .child(title),
                                    )
                                    .when(!placeholder.is_empty(), |col| {
                                        col.child(
                                            div()
                                                .text_meta()
                                                .text_color(c::text_subtle())
                                                .child(placeholder),
                                        )
                                    }),
                            )
                            .child(
                                Button::new("ext-qp-cancel")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Close)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.cancel_ext_host_modals(window, cx);
                                        this.restore_primary_focus(window, cx);
                                    })),
                            ),
                    )
                    .child(
                        v_flex()
                            .id("ext-qp-list")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.modal_scroll)
                            .p_1p5()
                            .gap_0p5()
                            .children(rows),
                    )
                    .when(qp.can_pick_many, |modal| {
                        let picked_count = qp.selected_indices.len();
                        modal.child(
                            h_flex()
                                .px_3()
                                .py_2()
                                .border_t_1()
                                .border_color(c::border())
                                .justify_between()
                                .items_center()
                                .child(
                                    div()
                                        .text_meta()
                                        .text_color(c::text_muted())
                                        .child(format!("{picked_count} selected")),
                                )
                                .child(
                                    Button::new("ext-qp-confirm-many")
                                        .primary()
                                        .xsmall()
                                        .label("Confirm Selection")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            let indices = this
                                                .ext_quick_pick
                                                .take()
                                                .map(|s| s.selected_indices)
                                                .unwrap_or_default();
                                            this.modal_selected_index = 0;
                                            this.ext_host.reply_ui(
                                                req_id,
                                                json!({ "cancelled": false, "indices": indices }),
                                            );
                                            this.restore_primary_focus(window, cx);
                                            cx.notify();
                                        })),
                                ),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_ext_input_box(&self, ib: &ExtInputBoxState, cx: &mut Context<Self>) -> AnyElement {
        let title = if ib.title.is_empty() {
            "Extension Input".to_owned()
        } else {
            ib.title.clone()
        };
        let prompt = if !ib.prompt.is_empty() {
            ib.prompt.clone()
        } else {
            ib.placeholder.clone()
        };
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_start()
            .justify_center()
            .pt(px(64.))
            .bg(c::overlay())
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.cancel_ext_host_modals(window, cx)),
            )
            .child(
                v_flex()
                    .w(px(460.))
                    .p_3()
                    .gap_2()
                    .radius_surface()
                    .border_1()
                    .border_color(c::accent())
                    .bg(c::elevated())
                    .shadow_lg()
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .text_body()
                            .font_semibold()
                            .text_color(c::text())
                            .child(title),
                    )
                    .when(!prompt.is_empty(), |d| {
                        d.child(div().text_meta().text_color(c::text_muted()).child(prompt))
                    })
                    .when(ib.password, |d| {
                        d.child(
                            div().text_meta().text_color(c::yellow()).child(
                                "Sensitive token / secret — encrypted at rest via OS DPAPI.",
                            ),
                        )
                    })
                    .child(
                        div()
                            .px_2()
                            .py_1()
                            .radius_control()
                            .border_1()
                            .border_color(c::border_strong())
                            .bg(c::editor_dark())
                            .child(
                                Textarea::new(&self.ext_input_field)
                                    .appearance(false)
                                    .bordered(false),
                            ),
                    )
                    .child(
                        h_flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("ext-ib-cancel")
                                    .ghost()
                                    .small()
                                    .label("Cancel")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.cancel_ext_host_modals(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("ext-ib-ok")
                                    .primary()
                                    .small()
                                    .label("Confirm")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.submit_ext_input_box(window, cx);
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_ext_message(&self, msg: &ExtMessageState, cx: &mut Context<Self>) -> AnyElement {
        let req_id = msg.id;
        let accent = match msg.level.as_str() {
            "error" => c::red(),
            "warn" => c::yellow(),
            _ => c::accent(),
        };
        let message = msg.message.clone();
        let detail = msg.detail.clone();
        let actions = msg.actions.clone();

        div()
            .absolute()
            .inset_0()
            .flex()
            .items_start()
            .justify_center()
            .pt(px(72.))
            .bg(c::overlay())
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.cancel_ext_host_modals(window, cx)),
            )
            .child(
                v_flex()
                    .w(px(460.))
                    .p_3()
                    .gap_2()
                    .radius_surface()
                    .border_1()
                    .border_color(accent)
                    .bg(c::elevated())
                    .shadow_lg()
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .text_body()
                            .font_medium()
                            .text_color(c::text())
                            .child(message),
                    )
                    .when(!detail.is_empty(), |d| {
                        d.child(div().text_meta().text_color(c::text_muted()).child(detail))
                    })
                    .child(
                        h_flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("ext-msg-dismiss")
                                    .ghost()
                                    .small()
                                    .label("Dismiss")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.cancel_ext_host_modals(window, cx);
                                    })),
                            )
                            .children(actions.into_iter().enumerate().map(|(ix, label)| {
                                let btn = Button::new(("ext-msg-act", ix)).small().label(label);
                                let btn = if ix == 0 { btn.primary() } else { btn };
                                btn.on_click(cx.listener(move |this, _, _, cx| {
                                    this.ext_message = None;
                                    this.ext_host.reply_ui(req_id, json!({ "actionIndex": ix }));
                                    cx.notify();
                                }))
                            })),
                    ),
            )
            .into_any_element()
    }

    /// Built-in first-class Google Colab Hub (`ViewKind::Colab`): manage Colab
    /// GPU/TPU runtimes, credit-conservation guardrails, ephemeral batch runs,
    /// workspace notebooks, or Colab Web side-by-side inside VelumCode.
    pub(crate) fn colab_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let has_colab = self.has_google_colab_installed();
        let node_ok = self.colab_node_available;
        let servers = self.kernel_listing.servers.clone();
        let has_servers = !servers.is_empty();
        let server_count = servers.len();
        let commands = self.kernel_listing.commands.clone();
        let err = self.kernel_picker_error.clone();
        let active_kernel = self.notebook.read(cx).active_server_label();
        let kernel_state = self.notebook.read(cx).kernel_state();
        let active_nb_path = self
            .notebook
            .read(cx)
            .current_path()
            .map(std::path::Path::to_path_buf);
        let workspace_notebooks: Vec<_> = self
            .workspace_files
            .iter()
            .filter(|f| crate::notebook::is_notebook_path(&f.path))
            .take(40)
            .cloned()
            .collect();
        let telemetry = self.colab_mcp.telemetry_snapshot();
        let cfg = telemetry.config.clone();
        let ccu_items: Vec<String> = self
            .ext_status_items
            .iter()
            .map(|it| it.text.trim().to_owned())
            .filter(|t| !t.is_empty())
            .collect();

        let (status_label, status_color) = if !node_ok {
            ("Node.js v18+ Required".to_owned(), c::red())
        } else if !has_colab {
            ("Setup Required".to_owned(), c::yellow())
        } else if has_servers {
            (
                format!(
                    "Active · {server_count} Runtime{}",
                    if server_count == 1 { "" } else { "s" }
                ),
                c::green(),
            )
        } else if telemetry.active_phase.is_some() {
            ("Running Ephemeral Job".to_owned(), c::accent())
        } else {
            ("Idle · 0 Billing".to_owned(), c::text_muted())
        };

        let billing_guard_note = if let Some(ref phase) = telemetry.active_phase {
            phase.clone()
        } else if has_servers {
            match telemetry.idle_remaining_secs {
                Some(rem) => format!("Auto-stop in {} if idle", format_duration_short(rem)),
                None if cfg.idle_shutdown_secs == 0 => {
                    "Idle auto-shutdown is off — stop runtimes when finished".to_owned()
                }
                None => "Runtime busy".to_owned(),
            }
        } else {
            "0 active runtimes — no Compute Units burning".to_owned()
        };

        let colab_stopping = self.colab_stopping;

        let guardrail_row = |title: &'static str, desc: &'static str, control: AnyElement| {
            h_flex()
                .py_1p5()
                .gap_3()
                .items_center()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(
                            div()
                                .text_meta()
                                .font_medium()
                                .text_color(c::text())
                                .child(title),
                        )
                        .child(div().text_meta().text_color(c::text_subtle()).child(desc)),
                )
                .child(control)
        };

        let idle_presets: &[(u64, &str)] = &[
            (0, "Off"),
            (120, "2m"),
            (300, "5m"),
            (600, "10m"),
            (900, "15m"),
        ];
        let idle_segmented = h_flex()
            .p_0p5()
            .gap_0p5()
            .radius_control()
            .border_1()
            .border_color(c::border_strong())
            .bg(c::bg())
            .children(idle_presets.iter().enumerate().map(|(ix, &(secs, label))| {
                let active = cfg.idle_shutdown_secs == secs;
                let btn = Button::new(("colab-idle-opt", ix)).xsmall().label(label);
                let btn = if active { btn.primary() } else { btn.ghost() };
                btn.on_click(cx.listener(move |this, _, _, cx| {
                    this.update_colab_guardrails(|g| g.idle_shutdown_secs = secs, cx);
                }))
            }))
            .into_any_element();

        let single_flight_on = cfg.single_flight;
        let single_flight_ctrl = h_flex()
            .p_0p5()
            .gap_0p5()
            .radius_control()
            .border_1()
            .border_color(c::border_strong())
            .bg(c::bg())
            .child({
                let b = Button::new("colab-sf-on").xsmall().label("On");
                let b = if single_flight_on {
                    b.primary()
                } else {
                    b.ghost()
                };
                b.on_click(cx.listener(|this, _, _, cx| {
                    this.update_colab_guardrails(|g| g.single_flight = true, cx);
                }))
            })
            .child({
                let b = Button::new("colab-sf-off").xsmall().label("Off");
                let b = if !single_flight_on {
                    b.primary()
                } else {
                    b.ghost()
                };
                b.on_click(cx.listener(|this, _, _, cx| {
                    this.update_colab_guardrails(|g| g.single_flight = false, cx);
                }))
            })
            .into_any_element();

        let coalesce_presets: &[(u64, &str)] = &[(0, "Off"), (5, "5s"), (12, "12s")];
        let coalesce_ctrl = h_flex()
            .p_0p5()
            .gap_0p5()
            .radius_control()
            .border_1()
            .border_color(c::border_strong())
            .bg(c::bg())
            .children(
                coalesce_presets
                    .iter()
                    .enumerate()
                    .map(|(ix, &(secs, label))| {
                        let active = cfg.batch_coalesce_secs == secs;
                        let btn = Button::new(("colab-coal-opt", ix)).xsmall().label(label);
                        let btn = if active { btn.primary() } else { btn.ghost() };
                        btn.on_click(cx.listener(move |this, _, _, cx| {
                            this.update_colab_guardrails(|g| g.batch_coalesce_secs = secs, cx);
                        }))
                    }),
            )
            .into_any_element();

        let quit_stop_on = cfg.shutdown_on_exit;
        let quit_stop_ctrl = h_flex()
            .p_0p5()
            .gap_0p5()
            .radius_control()
            .border_1()
            .border_color(c::border_strong())
            .bg(c::bg())
            .child({
                let b = Button::new("colab-quit-on").xsmall().label("On");
                let b = if quit_stop_on { b.primary() } else { b.ghost() };
                b.on_click(cx.listener(|this, _, _, cx| {
                    this.update_colab_guardrails(|g| g.shutdown_on_exit = true, cx);
                }))
            })
            .child({
                let b = Button::new("colab-quit-off").xsmall().label("Off");
                let b = if !quit_stop_on {
                    b.primary()
                } else {
                    b.ghost()
                };
                b.on_click(cx.listener(|this, _, _, cx| {
                    this.update_colab_guardrails(|g| g.shutdown_on_exit = false, cx);
                }))
            })
            .into_any_element();

        let acc_presets: &[&str] = &["CPU", "T4", "L4", "A100"];
        let acc_ctrl = h_flex()
            .p_0p5()
            .gap_0p5()
            .radius_control()
            .border_1()
            .border_color(c::border_strong())
            .bg(c::bg())
            .children(acc_presets.iter().enumerate().map(|(ix, &acc)| {
                let active = cfg.default_accelerator.eq_ignore_ascii_case(acc);
                let btn = Button::new(("colab-acc-opt", ix)).xsmall().label(acc);
                let btn = if active { btn.primary() } else { btn.ghost() };
                btn.on_click(cx.listener(move |this, _, _, cx| {
                    this.update_colab_guardrails(|g| g.default_accelerator = acc.to_owned(), cx);
                }))
            }))
            .into_any_element();

        v_flex()
            .size_full()
            .bg(c::bg())
            .child(
                h_flex()
                    .h(px(46.))
                    .flex_none()
                    .px_4()
                    .gap_2()
                    .bg(c::surface())
                    .border_b_1()
                    .border_color(c::border())
                    .items_center()
                    .child(Icon::new(IconName::Cpu).small().text_color(c::accent()))
                    .child(
                        div()
                            .text_body()
                            .font_semibold()
                            .text_color(c::text())
                            .child("Google Colab"),
                    )
                    .child(
                        h_flex()
                            .px_2()
                            .py_0p5()
                            .gap_1()
                            .rounded_full()
                            .bg(c::element())
                            .items_center()
                            .child(div().size(px(6.)).rounded_full().bg(if has_servers {
                                c::green()
                            } else if !node_ok {
                                c::red()
                            } else if !has_colab {
                                c::yellow()
                            } else {
                                c::green()
                            }))
                            .child(
                                div()
                                    .text_meta()
                                    .text_color(status_color)
                                    .child(status_label),
                            ),
                    )
                    .child(div().flex_1())
                    .when(has_servers, |row| {
                        row.child(
                            Button::new("colab-stop-all")
                                .danger()
                                .xsmall()
                                .icon(IconName::Square)
                                .label(if colab_stopping {
                                    "Stopping…"
                                } else {
                                    "Stop All Runtimes"
                                })
                                .disabled(colab_stopping)
                                .tooltip("Terminate all assigned Google Colab VMs immediately to stop Compute Unit billing")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.terminate_all_colab_servers(cx);
                                })),
                        )
                    })
                    .child(
                        Button::new("colab-new-nb")
                            .xsmall()
                            .icon(IconName::Plus)
                            .label("New Notebook")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.create_new_colab_notebook(window, cx);
                            })),
                    )
                    .child(
                        Button::new("colab-open-webview")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Globe)
                            .label("Colab Web")
                            .tooltip("Open colab.research.google.com in VelumCode Split Preview")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_colab_in_split_preview(window, cx);
                            })),
                    )
                    .child(
                        Button::new("colab-refresh")
                            .ghost()
                            .xsmall()
                            .icon(IconName::RefreshCw)
                            .disabled(self.kernel_picker_loading)
                            .tooltip("Refresh Google Colab runtimes")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.refresh_colab_hub(cx);
                            })),
                    )
                    .child(
                        Button::new("colab-back-editor")
                            .ghost()
                            .xsmall()
                            .label("Editor")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_view(ViewKind::Editor, cx);
                            })),
                    ),
            )
            .child(
                v_flex()
                    .id("colab-hub-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_4()
                    .gap_4()
                    .max_w(px(960.))
                    .w_full()
                    .mx_auto()
                    .when(!node_ok, |d| {
                        d.child(
                            v_flex()
                                .p_3()
                                .gap_1()
                                .radius_surface()
                                .border_1()
                                .border_color(c::red())
                                .bg(c::red().opacity(0.08))
                                .child(
                                    div()
                                        .text_body()
                                        .font_semibold()
                                        .text_color(c::red())
                                        .child("Node.js v18+ not detected on PATH"),
                                )
                                .child(
                                    div()
                                        .text_meta()
                                        .text_color(c::text_muted())
                                        .child(
                                            "Install Node.js LTS to sign in to Google Colab GPUs/TPUs natively, or connect a direct Jupyter URL below.",
                                        ),
                                ),
                        )
                    })
                    .when(node_ok && !has_colab, |d| {
                        d.child(
                            h_flex()
                                .p_3p5()
                                .gap_3()
                                .radius_surface()
                                .border_1()
                                .border_color(c::accent())
                                .bg(c::surface())
                                .items_center()
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .gap_1()
                                        .child(
                                            div()
                                                .text_body()
                                                .font_semibold()
                                                .text_color(c::text())
                                                .child("Built-in Google Colab GPU & TPU Runtime"),
                                        )
                                        .child(
                                            div()
                                                .text_meta()
                                                .text_color(c::text_muted())
                                                .child(
                                                    "Provision Google Colab's runtime engine once to authenticate with Google OAuth (DPAPI encrypted) so every AI provider can offload heavy GPU/TPU workloads with zero idle billing.",
                                                ),
                                        ),
                                )
                                .child(
                                    Button::new("colab-enable-builtin")
                                        .primary()
                                        .small()
                                        .label(if self.kernel_picker_loading {
                                            "Setting up…"
                                        } else {
                                            "Enable Google Colab"
                                        })
                                        .disabled(self.kernel_picker_loading)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.install_google_colab_now(cx);
                                        })),
                                ),
                        )
                    })
                    .when_some(err, |d, msg| {
                        d.child(
                            div()
                                .p_2p5()
                                .radius_control()
                                .border_1()
                                .border_color(c::red())
                                .bg(c::red().opacity(0.08))
                                .text_meta()
                                .text_color(c::red())
                                .child(msg),
                        )
                    })
                    .child(
                        v_flex()
                            .p_3p5()
                            .gap_2()
                            .radius_surface()
                            .border_1()
                            .border_color(c::border())
                            .bg(c::surface())
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_meta()
                                            .font_semibold()
                                            .text_color(c::text_subtle())
                                            .child("COLAB RUNTIMES & BILLING"),
                                    )
                                    .when(!ccu_items.is_empty(), |row| {
                                        row.child(
                                            div()
                                                .px_2()
                                                .py_0p5()
                                                .rounded_full()
                                                .bg(c::bg())
                                                .border_1()
                                                .border_color(c::border())
                                                .text_meta()
                                                .text_color(c::text_muted())
                                                .child(ccu_items.join(" · ")),
                                        )
                                    })
                                    .child(
                                        div()
                                            .px_2()
                                            .py_0p5()
                                            .rounded_full()
                                            .bg(c::bg())
                                            .text_meta()
                                            .text_color(
                                                if self.tools_permissions.enabled
                                                    && self.tools_permissions.colab
                                                {
                                                    c::green()
                                                } else {
                                                    c::text_muted()
                                                },
                                            )
                                            .child(
                                                if self.tools_permissions.enabled
                                                    && self.tools_permissions.colab
                                                {
                                                    "Agent MCP: On"
                                                } else {
                                                    "Agent MCP: Off"
                                                },
                                            ),
                                    )
                                    .when(self.kernel_picker_loading, |row| {
                                        row.child(
                                            div()
                                                .text_meta()
                                                .text_color(c::accent())
                                                .child("Querying Colab…"),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_meta()
                                    .text_color(if has_servers {
                                        c::text()
                                    } else {
                                        c::text_muted()
                                    })
                                    .child(billing_guard_note),
                            )
                            .when(!servers.is_empty(), |d| {
                                d.children(servers.into_iter().enumerate().map(|(ix, srv)| {
                                    let click_srv = srv.clone();
                                    let term_srv = srv.clone();
                                    h_flex()
                                        .id(("colab-hub-srv", ix))
                                        .px_2p5()
                                        .py_2()
                                        .gap_2()
                                        .radius_control()
                                        .bg(c::editor_dark())
                                        .border_1()
                                        .border_color(c::border())
                                        .items_center()
                                        .child(div().size(px(8.)).rounded_full().bg(c::green()))
                                        .child(
                                            v_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .child(
                                                    div()
                                                        .text_meta()
                                                        .font_medium()
                                                        .text_color(c::text())
                                                        .truncate()
                                                        .child(srv.label),
                                                )
                                                .child(
                                                    div()
                                                        .text_meta()
                                                        .text_color(c::text_subtle())
                                                        .child(srv.collection_label),
                                                ),
                                        )
                                        .child(
                                            Button::new(("colab-attach-srv", ix))
                                                .xsmall()
                                                .label("Attach")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.select_extension_server(
                                                        click_srv.clone(),
                                                        cx,
                                                    );
                                                    if this.notebook.read(cx).current_path().is_some()
                                                    {
                                                        this.show_view(ViewKind::Notebook, cx);
                                                    }
                                                })),
                                        )
                                        .child(
                                            Button::new(("colab-terminate-srv", ix))
                                                .danger()
                                                .xsmall()
                                                .icon(IconName::Square)
                                                .label("Terminate")
                                                .disabled(colab_stopping)
                                                .tooltip("Unassign this Colab VM immediately to stop Compute Unit billing")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.terminate_colab_server(
                                                        term_srv.clone(),
                                                        cx,
                                                    );
                                                })),
                                        )
                                }))
                            })
                            .when(!commands.is_empty(), |d| {
                                d.child(
                                    h_flex()
                                        .flex_wrap()
                                        .gap_2()
                                        .pt_1()
                                        .children(commands.into_iter().enumerate().map(
                                            |(ix, cmd)| {
                                                let click_cmd = cmd.clone();
                                                Button::new(("colab-hub-cmd", ix))
                                                    .small()
                                                    .icon(IconName::ChevronRight)
                                                    .label(cmd.clean_label)
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.run_extension_jupyter_cmd(
                                                            click_cmd.clone(),
                                                            cx,
                                                        );
                                                    }))
                                            },
                                        )),
                                )
                            })
                            .when(
                                !self.kernel_picker_loading
                                    && has_colab
                                    && !has_servers
                                    && self.kernel_listing.commands.is_empty(),
                                |d| {
                                    d.child(
                                        div()
                                            .text_meta()
                                            .text_color(c::text_muted())
                                            .child(
                                                "No Colab runtimes running. Providers automatically boot and tear down GPUs on demand via colab_run_ephemeral, or click Refresh to sign in.",
                                            ),
                                    )
                                },
                            ),
                    )
                    .child(
                        v_flex()
                            .p_3p5()
                            .gap_1()
                            .radius_surface()
                            .border_1()
                            .border_color(c::border())
                            .bg(c::surface())
                            .child(
                                div()
                                    .pb_1()
                                    .text_meta()
                                    .font_semibold()
                                    .text_color(c::text_subtle())
                                    .child("CREDIT-CONSERVATION GUARDRAILS"),
                            )
                            .child(guardrail_row(
                                "Idle auto-shutdown",
                                "Terminate unused Colab VMs automatically so idle GPUs never drain Compute Units.",
                                idle_segmented,
                            ))
                            .child(div().h(px(1.)).bg(c::border()))
                            .child(guardrail_row(
                                "Single-flight GPU lock",
                                "Allow only one Colab runtime at a time so parallel providers and sub-agents never spawn duplicate VMs.",
                                single_flight_ctrl,
                            ))
                            .child(div().h(px(1.)).bg(c::border()))
                            .child(guardrail_row(
                                "Batch coalescing window",
                                "Buffer concurrent ephemeral GPU calls briefly so parallel agents share a single VM boot.",
                                coalesce_ctrl,
                            ))
                            .child(div().h(px(1.)).bg(c::border()))
                            .child(guardrail_row(
                                "Stop runtimes on app quit",
                                "Automatically unassign active Google Colab runtimes when closing VelumCode.",
                                quit_stop_ctrl,
                            ))
                            .child(div().h(px(1.)).bg(c::border()))
                            .child(guardrail_row(
                                "Default accelerator",
                                "Hardware tier used by colab_run_ephemeral when a provider omits an accelerator.",
                                acc_ctrl,
                            ))
                            .child(div().h(px(1.)).bg(c::border()))
                            .child(
                                h_flex()
                                    .pt_1p5()
                                    .gap_3()
                                    .items_center()
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap_0p5()
                                            .child(
                                                div()
                                                    .text_meta()
                                                    .font_medium()
                                                    .text_color(c::text())
                                                    .child("Persistent Drive cache root"),
                                            )
                                            .child(
                                                div()
                                                    .text_meta()
                                                    .text_color(c::text_subtle())
                                                    .child("Stores reusable venv tarballs and HF_HOME / TORCH_HOME / PIP_CACHE_DIR across ephemeral runs."),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .px_2()
                                            .py_1()
                                            .radius_control()
                                            .border_1()
                                            .border_color(c::border())
                                            .bg(c::editor_dark())
                                            .text_meta()
                                            .text_color(c::text_muted())
                                            .child(cfg.drive_cache_root),
                                    ),
                            ),
                    )
                    .child(
                        v_flex()
                            .p_3p5()
                            .gap_2()
                            .radius_surface()
                            .border_1()
                            .border_color(c::border())
                            .bg(c::surface())
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_meta()
                                            .font_semibold()
                                            .text_color(c::text_subtle())
                                            .child("EPHEMERAL RUNS & CREDIT SAVINGS"),
                                    )
                                    .child(
                                        div()
                                            .text_meta()
                                            .text_color(c::text_muted())
                                            .child(format!(
                                                "Runs: {} · Boots saved: {} · Auto-stops: {}",
                                                telemetry.ephemeral_runs_total,
                                                telemetry.boots_saved_total,
                                                telemetry.auto_shutdowns
                                            )),
                                    ),
                            )
                            .when(telemetry.recent_runs.is_empty(), |d| {
                                d.child(
                                    div()
                                        .text_meta()
                                        .text_color(c::text_muted())
                                        .child(
                                            "No ephemeral GPU runs in this session yet. Any configured AI provider can invoke colab_run_ephemeral (pre-flight validated, Drive-cached, auto-terminated) or colab_cache_setup for heavy 3D, ML, or batch compute.",
                                        ),
                                )
                            })
                            .children(telemetry.recent_runs.into_iter().take(6).enumerate().map(
                                |(ix, run)| {
                                    let status_col = if run.status == "failed" {
                                        c::red()
                                    } else if run.runtime_terminated {
                                        c::green()
                                    } else {
                                        c::yellow()
                                    };
                                    h_flex()
                                        .id(("colab-run-rec", ix))
                                        .px_2p5()
                                        .py_1p5()
                                        .gap_2()
                                        .radius_control()
                                        .bg(c::editor_dark())
                                        .border_1()
                                        .border_color(c::border())
                                        .items_center()
                                        .child(div().size(px(6.)).rounded_full().bg(status_col))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .text_meta()
                                                .text_color(c::text())
                                                .truncate()
                                                .child(run.summary),
                                        )
                                        .child(
                                            div()
                                                .text_meta()
                                                .text_color(status_col)
                                                .child(run.phase),
                                        )
                                },
                            )),
                    )
                    .child(
                        v_flex()
                            .p_3p5()
                            .gap_2()
                            .radius_surface()
                            .border_1()
                            .border_color(c::border())
                            .bg(c::surface())
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_meta()
                                            .font_semibold()
                                            .text_color(c::text_subtle())
                                            .child("ACTIVE NOTEBOOK KERNEL"),
                                    )
                                    .when_some(active_nb_path.clone(), |row, nb_path| {
                                        let name = nb_path
                                            .file_name()
                                            .and_then(|n| n.to_str())
                                            .unwrap_or("Notebook")
                                            .to_owned();
                                        row.child(
                                            Button::new("colab-open-active-nb")
                                                .ghost()
                                                .xsmall()
                                                .label(format!("Open {name}"))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.show_view(ViewKind::Notebook, cx);
                                                })),
                                        )
                                    }),
                            )
                            .child(match active_kernel {
                                Some(label) => h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        div().size(px(8.)).rounded_full().bg(match kernel_state {
                                            crate::jupyter::KernelState::Busy => c::accent(),
                                            crate::jupyter::KernelState::Error => c::red(),
                                            crate::jupyter::KernelState::Connecting => c::yellow(),
                                            _ => c::green(),
                                        }),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_body()
                                            .font_medium()
                                            .text_color(c::text())
                                            .truncate()
                                            .child(label),
                                    )
                                    .child(
                                        Button::new("colab-switch-kernel")
                                            .ghost()
                                            .xsmall()
                                            .label("Switch Kernel…")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.open_kernel_picker(window, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("colab-disconnect-kernel")
                                            .ghost()
                                            .xsmall()
                                            .label("Detach")
                                            .tooltip("Detach notebook locally (remote Colab runtime stays active — use Terminate above to stop billing)")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.colab_mcp.clear_active_server();
                                                this.notebook
                                                    .update(cx, |nb, cx| nb.disconnect_kernel(cx));
                                                cx.notify();
                                            })),
                                    )
                                    .into_any_element(),
                                None => h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_meta()
                                            .text_color(c::text_muted())
                                            .child(
                                                "No notebook kernel attached. Attach a Colab runtime above or connect a direct Jupyter URL.",
                                            ),
                                    )
                                    .child(
                                        Button::new("colab-pick-kernel-btn")
                                            .ghost()
                                            .xsmall()
                                            .label("Kernel Picker…")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.open_kernel_picker(window, cx);
                                            })),
                                    )
                                    .into_any_element(),
                            }),
                    )
                    .child(
                        v_flex()
                            .p_3p5()
                            .gap_2()
                            .radius_surface()
                            .border_1()
                            .border_color(c::border())
                            .bg(c::surface())
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_meta()
                                            .font_semibold()
                                            .text_color(c::text_subtle())
                                            .child(format!(
                                                "WORKSPACE NOTEBOOKS ({})",
                                                workspace_notebooks.len()
                                            )),
                                    )
                                    .child(
                                        Button::new("colab-create-nb-inline")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Plus)
                                            .label("New .ipynb")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.create_new_colab_notebook(window, cx);
                                            })),
                                    ),
                            )
                            .when(workspace_notebooks.is_empty(), |d| {
                                d.child(
                                    h_flex()
                                        .py_2()
                                        .gap_2()
                                        .items_center()
                                        .child(
                                            div()
                                                .flex_1()
                                                .text_meta()
                                                .text_color(c::text_muted())
                                                .child("No .ipynb notebooks in this workspace yet."),
                                        )
                                        .child(
                                            Button::new("colab-create-starter")
                                                .small()
                                                .label("Create Starter Colab Notebook")
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.create_new_colab_notebook(window, cx);
                                                })),
                                        ),
                                )
                            })
                            .children(workspace_notebooks.into_iter().enumerate().map(
                                |(ix, file)| {
                                    let open_path = file.path.clone();
                                    h_flex()
                                        .id(("colab-ws-nb", ix))
                                        .px_2p5()
                                        .py_1p5()
                                        .gap_2()
                                        .radius_control()
                                        .cursor_pointer()
                                        .hover(|s| s.bg(c::element_hover()))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.open_in_editor(
                                                open_path.clone(),
                                                None,
                                                None,
                                                window,
                                                cx,
                                            );
                                        }))
                                        .child(
                                            Icon::new(IconName::FileText)
                                                .xsmall()
                                                .text_color(c::accent()),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .text_meta()
                                                .text_color(c::text())
                                                .truncate()
                                                .child(file.rel),
                                        )
                                        .child(
                                            div()
                                                .text_meta()
                                                .text_color(c::text_subtle())
                                                .child("Open"),
                                        )
                                },
                            )),
                    )
                    .child(
                        v_flex()
                            .p_3p5()
                            .gap_2()
                            .radius_surface()
                            .border_1()
                            .border_color(c::border())
                            .bg(c::surface())
                            .child(
                                div()
                                    .text_meta()
                                    .font_semibold()
                                    .text_color(c::text_subtle())
                                    .child("DIRECT JUPYTER / COLAB RUNTIME URL"),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        div()
                                            .flex_1()
                                            .px_2()
                                            .py_1()
                                            .radius_control()
                                            .border_1()
                                            .border_color(c::border_strong())
                                            .bg(c::editor_dark())
                                            .child(
                                                Textarea::new(&self.colab_url_input)
                                                    .appearance(false)
                                                    .bordered(false),
                                            ),
                                    )
                                    .child(
                                        Button::new("colab-connect-url")
                                            .small()
                                            .label("Connect URL")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.connect_colab_direct_url(cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("colab-open-external")
                                            .ghost()
                                            .small()
                                            .icon(IconName::ExternalLink)
                                            .label("Browser")
                                            .tooltip("Open colab.research.google.com in external browser")
                                            .on_click(cx.listener(|_, _, _, _| {
                                                open_external_url(
                                                    "https://colab.research.google.com",
                                                );
                                            })),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }
}

fn format_duration_short(secs: u64) -> String {
    let mins = secs / 60;
    let rem = secs % 60;
    if mins == 0 {
        format!("{rem}s")
    } else if rem == 0 {
        format!("{mins}m")
    } else {
        format!("{mins}m {rem:02}s")
    }
}

fn next_colab_notebook_path(workspace: &std::path::Path) -> std::path::PathBuf {
    let first = workspace.join("colab_notebook.ipynb");
    if !first.exists() {
        return first;
    }
    for n in 2..=999 {
        let candidate = workspace.join(format!("colab_notebook_{n}.ipynb"));
        if !candidate.exists() {
            return candidate;
        }
    }
    workspace.join("colab_notebook_new.ipynb")
}

fn starter_colab_notebook_json() -> String {
    serde_json::to_string_pretty(&json!({
        "cells": [
            {
                "cell_type": "markdown",
                "id": "cell-1",
                "metadata": {},
                "source": [
                    "# VelumCode Google Colab Notebook\n",
                    "Connected via VelumCode's built-in Google Colab runtime."
                ]
            },
            {
                "cell_type": "code",
                "execution_count": null,
                "id": "cell-2",
                "metadata": {},
                "outputs": [],
                "source": [
                    "import sys, platform\n",
                    "print('Python:', sys.version.split()[0], '| Host:', platform.platform())\n",
                    "try:\n",
                    "    import torch\n",
                    "    print('CUDA:', torch.cuda.is_available(), torch.cuda.get_device_name(0) if torch.cuda.is_available() else 'CPU')\n",
                    "except ImportError:\n",
                    "    print('PyTorch not installed in this runtime')"
                ]
            }
        ],
        "metadata": {
            "kernelspec": {
                "display_name": "Python 3",
                "language": "python",
                "name": "python3"
            },
            "language_info": {
                "name": "python"
            }
        },
        "nbformat": 4,
        "nbformat_minor": 5
    }))
    .unwrap_or_else(|_| "{}".into())
}
