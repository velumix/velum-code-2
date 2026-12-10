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
    pub items: Vec<QuickPickItemData>,
}

#[derive(Clone)]
pub(crate) struct ExtInputBoxState {
    pub id: u64,
    pub title: String,
    pub prompt: String,
    pub placeholder: String,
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
            .any(|e| e.enabled && e.id.eq_ignore_ascii_case("google.colab"))
    }

    /// Activates all enabled Open VSX extensions that ship a Node.js `"main"` entrypoint.
    pub(crate) fn activate_runtime_extensions(&mut self, cx: &mut Context<Self>) {
        let candidates: Vec<(String, String, Option<String>)> = self
            .installed_extensions
            .iter()
            .filter(|e| e.enabled && e.main_entry.is_some())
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
                items,
            } => {
                self.ext_quick_pick = Some(ExtQuickPickState {
                    id,
                    title,
                    placeholder,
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
            } => {
                self.ext_input_box = Some(ExtInputBoxState {
                    id,
                    title,
                    prompt,
                    placeholder,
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
            .filter(|e| e.enabled && e.main_entry.is_some())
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
                Err(err) => {
                    this.kernel_picker_loading = false;
                    this.kernel_picker_error = Some(err);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn select_extension_server(&mut self, srv: ExtJupyterServer, cx: &mut Context<Self>) {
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

    pub(crate) fn cancel_ext_host_modals(&mut self, cx: &mut Context<Self>) {
        self.kernel_picker_open = false;
        if let Some(qp) = self.ext_quick_pick.take() {
            self.ext_host.reply_ui(qp.id, json!({ "cancelled": true }));
        }
        if let Some(ib) = self.ext_input_box.take() {
            self.ext_host.reply_ui(ib.id, json!({ "cancelled": true }));
        }
        if let Some(msg) = self.ext_message.take() {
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
                h_flex()
                    .id(("ext-qp-item", idx))
                    .px_2p5()
                    .py_1p5()
                    .gap_2()
                    .radius_control()
                    .cursor_pointer()
                    .when(is_sel, |d| d.bg(c::element_selected()))
                    .when(!is_sel, |d| d.hover(|s| s.bg(c::element_hover())))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.ext_quick_pick = None;
                        this.modal_selected_index = 0;
                        this.ext_host
                            .reply_ui(req_id, json!({ "cancelled": false, "index": idx }));
                        this.restore_primary_focus(window, cx);
                        cx.notify();
                    }))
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
                    this.cancel_ext_host_modals(cx);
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
                                        this.cancel_ext_host_modals(cx);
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
                    ),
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
                cx.listener(|this, _, _, cx| this.cancel_ext_host_modals(cx)),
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
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.cancel_ext_host_modals(cx);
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
                cx.listener(|this, _, _, cx| this.cancel_ext_host_modals(cx)),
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
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.cancel_ext_host_modals(cx);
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
}

#[cfg(test)]
mod tests {
    use super::is_allowed_external_url;

    #[test]
    fn allows_oauth_urls_with_query_ampersands() {
        let oauth = "https://accounts.google.com/o/oauth2/v2/auth?access_type=offline&response_type=code&code_challenge_method=S256&redirect_uri=http%3A%2F%2F127.0.0.1%3A54321&state=nonce%3Dabc&scope=profile%20email&code_challenge=xyz&client_id=12345.apps.googleusercontent.com";
        assert!(is_allowed_external_url(oauth));
        assert!(is_allowed_external_url(
            "http://127.0.0.1:8888/callback?code=1&state=2"
        ));
        assert!(is_allowed_external_url("mailto:support@velumix.dev"));
    }

    #[test]
    fn rejects_non_web_or_control_urls() {
        assert!(!is_allowed_external_url(""));
        assert!(!is_allowed_external_url(
            "file:///C:/Windows/System32/calc.exe"
        ));
        assert!(!is_allowed_external_url("cmd.exe /c calc"));
        assert!(!is_allowed_external_url("https://example.com/a\nb"));
    }
}
