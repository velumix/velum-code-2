//! Editor event handling, split panes, toolchains, GitHub auto-updater,
//! inline AI edits, pre-turn checkpoints, and LSP quick fixes.
use std::path::PathBuf;

use gpui::*;
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, Icon, IconName, Sizable as _,
};
use gpui_kit_assets::IconName as KitIcon;

use crate::backend;
use crate::checkpoints;
use crate::editor::{self, EditorEvent, EditorPane};
use crate::palette as c;
use crate::sample::Entry;
use crate::toolchains;
use crate::ui::UiStyled as _;
use crate::updater;
use crate::watcher;
use crate::workspace::record_recent_workspace;
use crate::{Backend, EditorGroup, Notification, ViewKind, Workspace};

impl Workspace {
    /// The backend handle, once startup finished.
    pub(crate) fn app_handle(&self) -> Option<backend::AppHandle> {
        match &self.backend {
            Backend::Ready { app, .. } => Some(app.clone()),
            _ => None,
        }
    }

    /// The folder panels, explorer, and the agent work in.
    pub(crate) fn workspace_path(&self) -> String {
        if let Some(ws) = &self.workspace_override {
            if !ws.is_empty() && std::path::Path::new(ws).is_dir() {
                return ws.clone();
            }
        }
        if let Some(thread) = self.threads.get(self.active) {
            if !thread.workspace.is_empty() {
                return thread.workspace.clone();
            }
        }
        if let Ok(workspace) = std::env::var("VELUM_WORKSPACE") {
            if !workspace.is_empty() {
                return workspace;
            }
        }
        if let Ok(cwd) = std::env::current_dir() {
            return cwd.display().to_string();
        }
        std::env::var("USERPROFILE").unwrap_or_else(|_| ".".into())
    }

    pub(crate) fn active_editor(&self) -> Entity<EditorPane> {
        if self.editor_split_open && self.focused_editor == EditorGroup::Secondary {
            self.editor_split.clone()
        } else {
            self.editor.clone()
        }
    }

    pub(crate) fn set_focused_editor(&mut self, group: EditorGroup, cx: &mut Context<Self>) {
        self.focused_editor = group;
        self.editor.update(cx, |e, cx| {
            e.set_focused_group(group == EditorGroup::Primary, cx)
        });
        self.editor_split.update(cx, |e, cx| {
            e.set_focused_group(group == EditorGroup::Secondary, cx)
        });
    }

    pub(crate) fn handle_editor_event(
        &mut self,
        group: EditorGroup,
        event: &EditorEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            EditorEvent::Focused => {
                self.set_focused_editor(group, cx);
                self.refresh_outline(cx);
                cx.notify();
            }
            EditorEvent::ActiveFileChanged(path) => {
                if group == self.focused_editor || !self.editor_split_open {
                    self.explorer
                        .update(cx, |e, cx| e.set_active_file(path.clone(), cx));
                    self.refresh_outline(cx);
                }
                self.sync_session_tabs_and_save(cx);
                cx.notify();
            }
            EditorEvent::AttachToAgent(path) => {
                self.attach_context_path(path.clone());
                if self.view != ViewKind::Chat {
                    self.agent_dock_open = true;
                }
                self.composer.update(cx, |s, cx| s.focus(window, cx));
                cx.notify();
            }
            EditorEvent::OpenToSide(path) => {
                self.open_to_side(path.clone(), group, window, cx);
            }
            EditorEvent::SavedFile(path) => {
                let sibling = match group {
                    EditorGroup::Primary => self.editor_split.clone(),
                    EditorGroup::Secondary => self.editor.clone(),
                };
                sibling.update(cx, |e, cx| e.sync_external_save(path, window, cx));
                if self.preview_open {
                    let is_web_asset =
                        path.extension()
                            .and_then(|e| e.to_str())
                            .is_some_and(|ext| {
                                matches!(
                                    ext.to_ascii_lowercase().as_str(),
                                    "html"
                                        | "htm"
                                        | "css"
                                        | "js"
                                        | "jsx"
                                        | "ts"
                                        | "tsx"
                                        | "svelte"
                                        | "vue"
                                )
                            });
                    if is_web_asset {
                        self.preview.read(cx).reload_if_web();
                    }
                }
                self.refresh_outline(cx);
                self.auto_push_saved_luau_file(path, cx);
            }
            EditorEvent::OpenPreview { path, content } => {
                self.open_file_preview(path.clone(), content.clone(), window, cx);
            }
            EditorEvent::TextChanged { path, content } => {
                if self.editor_split_open {
                    let sibling = match group {
                        EditorGroup::Primary => self.editor_split.clone(),
                        EditorGroup::Secondary => self.editor.clone(),
                    };
                    sibling.update(cx, |e, cx| {
                        e.sync_external_edit(path, content, window, cx);
                    });
                }
                if self.preview_open {
                    self.preview.update(cx, |p, cx| {
                        p.update_markdown_if_matching(path, content.clone(), cx);
                        p.update_wgsl_if_matching(path, content.clone(), cx);
                    });
                }
            }
            EditorEvent::DiagnosticsChanged { errors, warnings } => {
                self.lsp_errors = *errors;
                self.lsp_warnings = *warnings;
                cx.notify();
            }
            EditorEvent::OpenQuickFile => self.open_quick_file(window, cx),
            EditorEvent::OpenFilePicker => self.pick_file_to_open(window, cx),
            EditorEvent::OpenDiff => self.show_view(ViewKind::Diff, cx),
            EditorEvent::RequestCodeActions => self.open_quick_fix(window, cx),
            EditorEvent::FocusAgent => {
                if self.view != ViewKind::Chat {
                    self.agent_dock_open = true;
                }
                self.composer.update(cx, |s, cx| s.focus(window, cx));
                cx.notify();
            }
            EditorEvent::Notice { text, error } => {
                self.notifications.push(Notification {
                    tab: None,
                    text: text.clone(),
                    error: *error,
                });
                cx.notify();
            }
        }
    }

    pub(crate) fn toggle_split_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor_split_open = !self.editor_split_open;
        if self.editor_split_open {
            self.view = ViewKind::Editor;
            let secondary_empty = self.editor_split.read(cx).active_status(cx).is_none();
            if secondary_empty {
                if let Some((path, _)) = self.editor.read(cx).active_file_snapshot(cx) {
                    self.editor_split
                        .update(cx, |e, cx| e.open_file(path, None, None, window, cx));
                }
            }
            self.set_focused_editor(EditorGroup::Secondary, cx);
        } else {
            self.set_focused_editor(EditorGroup::Primary, cx);
        }
        self.save_shell_preferences();
        cx.notify();
    }

    pub(crate) fn open_to_side(
        &mut self,
        path: PathBuf,
        from: EditorGroup,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.view = ViewKind::Editor;
        self.editor_split_open = true;
        let target_group = match from {
            EditorGroup::Primary => EditorGroup::Secondary,
            EditorGroup::Secondary => EditorGroup::Primary,
        };
        let target = match target_group {
            EditorGroup::Primary => self.editor.clone(),
            EditorGroup::Secondary => self.editor_split.clone(),
        };
        self.set_focused_editor(target_group, cx);
        target.update(cx, |e, cx| e.open_file(path, None, None, window, cx));
        self.save_shell_preferences();
        cx.notify();
    }

    pub(crate) fn format_active_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.active_editor()
            .update(cx, |e, cx| e.format_active(window, cx));
    }

    pub(crate) fn rename_symbol(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.active_editor()
            .update(cx, |e, cx| e.start_rename(window, cx));
    }

    pub(crate) fn send_selection_to_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.active_editor()
            .update(cx, |e, cx| e.attach_active_to_agent(cx));
        if self.view != ViewKind::Chat {
            self.agent_dock_open = true;
        }
        self.composer.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    pub(crate) fn toggle_soft_wrap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.soft_wrap = !self.soft_wrap;
        let wrap = self.soft_wrap;
        self.editor
            .update(cx, |e, cx| e.set_soft_wrap(wrap, window, cx));
        self.editor_split
            .update(cx, |e, cx| e.set_soft_wrap(wrap, window, cx));
        self.save_shell_preferences();
        cx.notify();
    }

    pub(crate) fn adjust_editor_font(&mut self, delta: f32, reset: bool, cx: &mut Context<Self>) {
        self.editor_font_size = if reset {
            13.
        } else {
            (self.editor_font_size + delta).clamp(9., 28.)
        };
        let size = self.editor_font_size;
        self.editor.update(cx, |e, cx| e.set_font_size(size, cx));
        self.editor_split
            .update(cx, |e, cx| e.set_font_size(size, cx));
        self.notebook.update(cx, |n, cx| n.set_font_size(size, cx));
        if let Some(dock) = &self.terminal {
            dock.update(cx, |d, cx| d.set_font_size(size, cx));
        }
        self.save_shell_preferences();
        cx.notify();
    }

    /// Keeps Explorer, Editor breadcrumbs, Quick Open index, and git branch aligned.
    pub(crate) fn sync_workspace_views(&mut self, cx: &mut Context<Self>) {
        let ws = self.workspace_path();
        self.synced_workspace = ws.clone();
        record_recent_workspace(&mut self.recent_workspaces, &ws);
        self.fs_watcher = Some(watcher::WorkspaceWatcher::start(
            PathBuf::from(&ws),
            self.fs_tx.clone(),
        ));
        self.lsp.set_workspace(PathBuf::from(&ws));
        self.colab_mcp.clear_active_server();
        self.ext_host.set_workspace(PathBuf::from(&ws));
        self.sync_forge_workspace(cx);
        self.ext_status_items.clear();
        self.ext_progress = None;
        self.ext_commands.clear();
        self.kernel_listing = crate::ext_host::JupyterListing::default();
        self.activate_runtime_extensions(cx);
        // Reset workspace-scoped Team Room, Board, and bot private memory state
        // so switching repos never leaks messages, badges, or notes across workspaces.
        self.team_view_data = None;
        self.team_last_id = None;
        self.team_seen_id = None;
        self.team_seen_initialized = false;
        self.team_bot_filter = None;
        self.team_notice = None;
        self.team_confirm_clear = false;
        self.team_req_gen = self.team_req_gen.wrapping_add(1);
        self.board = None;
        self.bot_studio.private_memory = None;
        if self.view == ViewKind::Team {
            self.open_team(cx);
        } else if self.view == ViewKind::Kanban {
            self.load_board(cx);
        }
        if let Some(dock) = &self.terminal {
            dock.update(cx, |d, _| d.set_workspace(ws.clone()));
        }
        self.checkpoints.clear();
        self.checkpoint_banner_dismissed = false;
        self.lsp_errors = 0;
        self.lsp_warnings = 0;
        self.explorer
            .update(cx, |e, cx| e.set_root(PathBuf::from(&ws), cx));
        self.editor
            .update(cx, |e, cx| e.set_workspace(ws.clone(), cx));
        self.editor_split
            .update(cx, |e, cx| e.set_workspace(ws.clone(), cx));
        self.diff_panel
            .update(cx, |d, cx| d.set_workspace(ws.clone(), cx));
        self.search_panel
            .update(cx, |s, cx| s.set_workspace(ws, cx));
        self.load_branch(cx);
        self.refresh_file_index(cx);
        self.scan_toolchains(cx);
    }

    pub(crate) fn scan_toolchains(&mut self, cx: &mut Context<Self>) {
        let expected_ws = self.workspace_path();
        let workspace = PathBuf::from(&expected_ws);
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let has_place = workspace.join("place.json").is_file();
            let list = toolchains::scan_workspace(&workspace);
            let _ = tx.send((has_place, list));
        });
        cx.spawn(async move |this, cx| {
            let Ok((has_place, list)) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if this.workspace_path() == expected_ws {
                    this.has_gojo_place_file = has_place;
                    this.toolchains = list;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn check_for_updates(&mut self, interactive: bool, cx: &mut Context<Self>) {
        if matches!(
            self.update_state,
            updater::UpdateState::Checking
                | updater::UpdateState::Downloading { .. }
                | updater::UpdateState::Installing { .. }
        ) {
            return;
        }
        self.update_state = updater::UpdateState::Checking;
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(updater::check_for_updates());
        });
        cx.spawn(async move |this, cx| {
            let Ok(outcome) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                match outcome {
                    updater::UpdateCheckResult::Available(info) => {
                        let msg = format!(
                            "VelumCode v{} is available on GitHub (current v{}).",
                            info.version,
                            updater::CURRENT_VERSION
                        );
                        this.update_state = updater::UpdateState::Available(info);
                        this.notifications.push(Notification {
                            tab: None,
                            text: msg,
                            error: false,
                        });
                    }
                    updater::UpdateCheckResult::UpToDate { latest, .. } => {
                        this.update_state = updater::UpdateState::UpToDate { latest };
                    }
                    updater::UpdateCheckResult::Failed(err) => {
                        if interactive {
                            this.update_state = updater::UpdateState::Error(err.clone());
                            this.notifications.push(Notification {
                                tab: None,
                                text: format!("Update check failed: {err}"),
                                error: true,
                            });
                        } else {
                            this.update_state = updater::UpdateState::Idle;
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn install_available_update(&mut self, cx: &mut Context<Self>) {
        let info = match &self.update_state {
            updater::UpdateState::Available(info) => info.clone(),
            _ => return,
        };
        let app = self.app_handle();
        if let Some(ref handle) = app {
            if let Err(err) = backend::begin_update(handle) {
                self.update_state = updater::UpdateState::Error(err.clone());
                self.notifications.push(Notification {
                    tab: None,
                    text: err,
                    error: true,
                });
                cx.notify();
                return;
            }
        }
        let version = info.version.clone();
        self.update_state = updater::UpdateState::Downloading {
            version: version.clone(),
        };
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        let app_for_worker = app;
        std::thread::spawn(move || {
            let outcome = (|| -> anyhow::Result<PathBuf> {
                if let Some(ref handle) = app_for_worker {
                    backend::flush_history(handle).map_err(|e| anyhow::anyhow!("{e}"))?;
                }
                updater::download_and_launch_installer(&info)
            })();
            if outcome.is_err() {
                if let Some(ref handle) = app_for_worker {
                    backend::cancel_update(handle);
                }
            }
            let _ = tx.send(outcome);
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let should_quit = this
                .update(cx, |this, cx| match result {
                    Ok(_) => {
                        this.update_state = updater::UpdateState::Installing {
                            version: version.clone(),
                        };
                        this.notifications.push(Notification {
                            tab: None,
                            text: format!(
                                "Installing VelumCode v{version} — app will restart automatically…"
                            ),
                            error: false,
                        });
                        cx.notify();
                        true
                    }
                    Err(err) => {
                        let msg = format!("Update install failed: {err}");
                        this.update_state = updater::UpdateState::Error(msg.clone());
                        this.notifications.push(Notification {
                            tab: None,
                            text: msg,
                            error: true,
                        });
                        cx.notify();
                        false
                    }
                })
                .unwrap_or(false);
            if should_quit {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(350))
                    .await;
                backend::shutdown_active();
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
    }

    pub(crate) fn install_toolchain(&mut self, key: String, cx: &mut Context<Self>) {
        if !self.toolchain_installing.insert(key.clone()) {
            return;
        }
        let label = toolchains::spec_by_key(&key)
            .map(|s| s.server_name)
            .unwrap_or("language server");
        self.toolchain_notice = Some((format!("Installing {label}…"), false));
        cx.notify();

        let install_key = key.clone();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(toolchains::install_toolchain(&install_key));
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.toolchain_installing.remove(&key);
                match result {
                    Ok(msg) => {
                        this.toolchain_notice = Some((msg.clone(), false));
                        this.notifications.push(Notification {
                            tab: None,
                            text: msg,
                            error: false,
                        });
                        this.lsp.reset_server(&key);
                        this.editor.read(cx).reannounce_open_tabs(cx);
                        this.editor_split.read(cx).reannounce_open_tabs(cx);
                        this.scan_toolchains(cx);
                    }
                    Err(err) => {
                        this.toolchain_notice = Some((err.clone(), true));
                        this.notifications.push(Notification {
                            tab: None,
                            text: err,
                            error: true,
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn install_all_detected_toolchains(&mut self, cx: &mut Context<Self>) {
        let missing: Vec<String> = self
            .toolchains
            .iter()
            .filter(|t| t.detected_in_workspace && !t.is_installed())
            .map(|t| t.spec.key.to_owned())
            .collect();
        for key in missing {
            self.install_toolchain(key, cx);
        }
    }

    /// Returns a missing toolchain to offer via the slim editor banner, prioritizing
    /// the active open file's language (e.g. opening `.luau`) and then workspace-detected
    /// project languages.
    pub(crate) fn missing_banner_toolchain(&self, cx: &App) -> Option<toolchains::ToolchainStatus> {
        if let Some(status) = self.active_editor().read(cx).active_status(cx) {
            if let Some(spec) = toolchains::spec_for_language(status.language.id) {
                if !self.toolchain_banner_dismissed.contains(spec.key) {
                    if let Some(tc) = self
                        .toolchains
                        .iter()
                        .find(|t| t.spec.key == spec.key && !t.is_installed())
                    {
                        return Some(tc.clone());
                    }
                }
            }
        }
        self.toolchains
            .iter()
            .find(|t| {
                t.detected_in_workspace
                    && !t.is_installed()
                    && !self.toolchain_banner_dismissed.contains(t.spec.key)
            })
            .cloned()
    }

    pub(crate) fn toolchain_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some(tc) = self.missing_banner_toolchain(cx) {
            let key = tc.spec.key.to_owned();
            let dismiss_key = key.clone();
            let installing = self.toolchain_installing.contains(tc.spec.key);
            return Some(
                h_flex()
                    .row_tall()
                    .flex_none()
                    .px_3()
                    .gap_2()
                    .bg(c::surface())
                    .border_b_1()
                    .border_color(c::border())
                    .text_meta()
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .xsmall()
                            .text_color(c::yellow()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_color(c::text_muted())
                            .child(format!(
                                "Detected {} — {} is not installed ({})",
                                tc.spec.name, tc.spec.server_name, tc.spec.install_hint
                            )),
                    )
                    .child(
                        Button::new("banner-install-toolchain")
                            .primary()
                            .xsmall()
                            .label(if installing {
                                "Installing…"
                            } else {
                                "Auto-Install"
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.install_toolchain(key.clone(), cx);
                            })),
                    )
                    .child(
                        Button::new("banner-manage-toolchains")
                            .ghost()
                            .xsmall()
                            .label("Toolchains")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_view(ViewKind::Settings, cx);
                            })),
                    )
                    .child(
                        Button::new("banner-dismiss-toolchain")
                            .ghost()
                            .xsmall()
                            .icon(KitIcon::X)
                            .tooltip("Dismiss for this session")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toolchain_banner_dismissed.insert(dismiss_key.clone());
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            );
        }
        None
    }

    pub(crate) fn open_inline_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.active_editor().read(cx).active_edit_target(cx) else {
            self.notifications.push(Notification {
                tab: None,
                text: "Open a file in the editor before using Inline AI Edit (Ctrl+K).".into(),
                error: false,
            });
            cx.notify();
            return;
        };
        self.close_all_overlays(window, cx);
        self.inline_edit_target = Some(target);
        self.inline_edit_open = true;
        self.inline_edit_input.update(cx, |s, cx| {
            s.set_value("", window, cx);
            s.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn close_inline_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.inline_edit_open = false;
        self.inline_edit_target = None;
        self.inline_edit_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.restore_primary_focus(window, cx);
        cx.notify();
    }

    pub(crate) fn submit_inline_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let instruction = self.inline_edit_input.read(cx).value().trim().to_owned();
        let Some(target) = self.inline_edit_target.clone() else {
            self.close_inline_edit(window, cx);
            return;
        };
        if instruction.is_empty() {
            return;
        }
        // Save the active buffer first so the agent edits the latest text on disk.
        self.save_active_file(window, cx);
        self.close_inline_edit(window, cx);

        if self.threads.is_empty() {
            self.new_thread(cx);
        }
        let session = self
            .threads
            .get(self.active)
            .and_then(|t| t.session.clone());
        let (Backend::Ready { app, .. }, Some(session)) = (&self.backend, session) else {
            self.notifications.push(Notification {
                tab: None,
                text: "Agent session isn't connected yet. Start a thread first.".into(),
                error: true,
            });
            cx.notify();
            return;
        };
        let prompt = editor::build_inline_edit_prompt(&target, &instruction);
        let mut open_paths = self.editor.read(cx).open_tab_paths();
        open_paths.extend(self.editor_split.read(cx).open_tab_paths());
        let workspace_dir = PathBuf::from(self.workspace_path());
        let cp_label = format!("Inline Edit: {}", target.display_ref);
        let app = app.clone();
        let yolo = self.active_yolo();
        let active_ix = self.active;
        let provider_label = self.threads[active_ix].provider.label();
        let already_running = self.threads[active_ix].running;
        self.threads[active_ix].running = true;
        if !already_running {
            self.threads[active_ix]
                .monitor
                .begin_connecting(provider_label);
        }
        self.ensure_status_timer(cx);
        self.checkpoint_banner_dismissed = true;
        self.inline_edit_pending_ref = Some(target.display_ref.clone());
        self.inline_edit_diff_ready = None;
        if self.view != ViewKind::Chat {
            self.agent_dock_open = true;
        }
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let cp = checkpoints::capture_checkpoint(&workspace_dir, cp_label, &open_paths);
            let res = backend::send(&app, &session, &prompt, yolo);
            let _ = tx.send((cp, res));
        });
        cx.spawn(async move |this, cx| {
            let Ok((cp, res)) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.checkpoints.push(cp);
                if let Err(error) = res {
                    this.inline_edit_pending_ref = None;
                    if let Some(thread) = this.threads.get_mut(active_ix) {
                        thread.running = false;
                        thread.monitor.on_turn_end("failed", Some(&error));
                    }
                    this.push(
                        active_ix,
                        Entry::Notice {
                            text: error.into(),
                            error: true,
                        },
                        cx,
                    );
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn checkpoint_review_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.checkpoint_banner_dismissed {
            return None;
        }
        let cp = self.checkpoints.latest()?;
        if cp.touched_files.is_empty() {
            return None;
        }
        let count = cp.touched_files.len();
        let label = cp.label.clone();
        let ws = cp.workspace.clone();
        let expanded = self.checkpoint_review_expanded;
        let file_rows: Vec<AnyElement> = if expanded {
            cp.touched_files
                .iter()
                .take(12)
                .enumerate()
                .map(|(ix, path)| {
                    let rel = path
                        .strip_prefix(&ws)
                        .unwrap_or(path)
                        .to_string_lossy()
                        .replace('\\', "/");
                    let open_path = path.clone();
                    let keep_path = path.clone();
                    let revert_path = path.clone();
                    h_flex()
                        .id(("cp-file-row", ix))
                        .px_3()
                        .py_0p5()
                        .gap_1p5()
                        .text_meta()
                        .border_t_1()
                        .border_color(c::border())
                        .child(
                            div()
                                .id(("cp-file-open", ix))
                                .flex_1()
                                .truncate()
                                .cursor_pointer()
                                .text_color(c::text_muted())
                                .hover(|s| s.text_color(c::accent()))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_in_editor(open_path.clone(), None, None, window, cx);
                                }))
                                .child(rel),
                        )
                        .child(
                            Button::new(("cp-file-keep", ix))
                                .ghost()
                                .xsmall()
                                .label("Keep")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.keep_checkpoint_file(keep_path.clone(), cx);
                                })),
                        )
                        .child(
                            Button::new(("cp-file-revert", ix))
                                .ghost()
                                .xsmall()
                                .label("Revert")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.revert_checkpoint_file(
                                        revert_path.clone(),
                                        Some(window),
                                        cx,
                                    );
                                })),
                        )
                        .into_any_element()
                })
                .collect()
        } else {
            Vec::new()
        };

        Some(
            v_flex()
                .flex_none()
                .bg(c::surface())
                .border_b_1()
                .border_color(c::accent())
                .child(
                    h_flex()
                        .row_tall()
                        .px_3()
                        .gap_2()
                        .text_meta()
                        .child(Icon::new(IconName::Bot).xsmall().text_color(c::accent()))
                        .child(
                            div()
                                .flex_1()
                                .truncate()
                                .text_color(c::text())
                                .child(format!(
                                    "Agent checkpoint · {count} file{} changed ({label})",
                                    if count == 1 { "" } else { "s" }
                                )),
                        )
                        .child(
                            Button::new("checkpoint-toggle-files")
                                .ghost()
                                .xsmall()
                                .label(if expanded {
                                    "Hide Files"
                                } else {
                                    "Review Files"
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.checkpoint_review_expanded =
                                        !this.checkpoint_review_expanded;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("checkpoint-view-diff")
                                .ghost()
                                .xsmall()
                                .label("Diff")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.show_view(ViewKind::Diff, cx);
                                })),
                        )
                        .child(
                            Button::new("checkpoint-restore")
                                .danger()
                                .xsmall()
                                .label("Revert All")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.restore_last_checkpoint(Some(window), cx);
                                })),
                        )
                        .child(
                            Button::new("checkpoint-keep")
                                .primary()
                                .xsmall()
                                .label("Keep All")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.checkpoint_banner_dismissed = true;
                                    this.checkpoint_review_expanded = false;
                                    cx.notify();
                                })),
                        ),
                )
                .children(file_rows)
                .into_any_element(),
        )
    }

    pub(crate) fn keep_checkpoint_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if let Some(cp) = self.checkpoints.latest_mut() {
            cp.touched_files.retain(|p| p != &path);
            if cp.touched_files.is_empty() {
                self.checkpoint_banner_dismissed = true;
                self.checkpoint_review_expanded = false;
            }
        }
        cx.notify();
    }

    pub(crate) fn revert_checkpoint_file(
        &mut self,
        path: PathBuf,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let Some(cp) = self.checkpoints.latest().cloned() else {
            return;
        };
        let display = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_owned();
        match checkpoints::restore_single_file(&cp, &path) {
            Ok(removed) => {
                if let Some(latest) = self.checkpoints.latest_mut() {
                    latest.touched_files.retain(|p| p != &path);
                    if latest.touched_files.is_empty() {
                        self.checkpoint_banner_dismissed = true;
                        self.checkpoint_review_expanded = false;
                    }
                }
                self.sync_disk_changes(window, cx);
                let action = if removed { "Removed" } else { "Reverted" };
                self.notifications.push(Notification {
                    tab: None,
                    text: format!("{action} {display} to pre-turn checkpoint."),
                    error: false,
                });
            }
            Err(err) => {
                self.notifications.push(Notification {
                    tab: None,
                    text: err,
                    error: true,
                });
            }
        }
        cx.notify();
    }

    pub(crate) fn restore_last_checkpoint(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let Some(cp) = self.checkpoints.pop_latest() else {
            self.notifications.push(Notification {
                tab: None,
                text: "No agent checkpoint available to restore.".into(),
                error: false,
            });
            cx.notify();
            return;
        };
        let label = cp.label.clone();
        match checkpoints::restore_checkpoint(&cp) {
            Ok(summary) => {
                self.checkpoint_banner_dismissed = true;
                self.checkpoint_review_expanded = false;
                self.inline_edit_diff_ready = None;
                self.sync_disk_changes(window, cx);
                self.notifications.push(Notification {
                    tab: None,
                    text: format!(
                        "Restored checkpoint \"{label}\" ({} restored, {} removed).",
                        summary.restored, summary.removed
                    ),
                    error: false,
                });
            }
            Err(err) => {
                self.checkpoints.push(cp);
                self.notifications.push(Notification {
                    tab: None,
                    text: format!("Checkpoint restore failed: {err}"),
                    error: true,
                });
            }
        }
        cx.notify();
    }

    pub(crate) fn open_quick_fix(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, lang_id, start, end)) =
            self.active_editor().read(cx).active_cursor_lsp_context(cx)
        else {
            return;
        };
        self.close_all_overlays(window, cx);
        self.quick_fix_open = true;
        self.quick_fix_loading = true;
        self.quick_fix_items.clear();
        self.modal_selected_index = 0;
        cx.notify();

        let Some(rx) = self.lsp.fetch_code_actions(&path, &lang_id, start, end) else {
            self.quick_fix_loading = false;
            cx.notify();
            return;
        };
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.quick_fix_loading = false;
                if let Ok(items) = result {
                    this.quick_fix_items = items;
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn apply_quick_fix(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(item) = self.quick_fix_items.get(ix).cloned() else {
            return;
        };
        self.quick_fix_open = false;
        self.quick_fix_items.clear();
        self.modal_selected_index = 0;
        let title = item.title.clone();
        let edits = item.edits;
        let touched = self
            .active_editor()
            .update(cx, |e, cx| e.apply_workspace_edits(edits, window, cx));
        if touched > 0 {
            self.notifications.push(Notification {
                tab: None,
                text: format!("Applied quick fix: {title}"),
                error: false,
            });
        }
        cx.notify();
    }

    /// Queries LSP `textDocument/references` at the active cursor (`Shift+F12`).
    pub(crate) fn open_references(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, lang_id, start, _)) =
            self.active_editor().read(cx).active_cursor_lsp_context(cx)
        else {
            return;
        };
        self.close_all_overlays(window, cx);
        self.references_open = true;
        self.references_loading = true;
        self.references_items.clear();
        self.modal_selected_index = 0;
        self.modal_scroll.scroll_to_item(0);
        cx.notify();

        let Some(rx) = self.lsp.request_references(&path, &lang_id, start) else {
            self.references_loading = false;
            cx.notify();
            return;
        };
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.references_loading = false;
                if let Ok(items) = result {
                    this.references_items = items;
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn jump_reference(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(item) = self.references_items.get(ix).cloned() else {
            return;
        };
        self.references_open = false;
        self.modal_selected_index = 0;
        self.open_in_editor(item.path, Some(item.line), Some(item.column), window, cx);
    }

    /// Toggles the floating Workspace Problems Panel (`Ctrl+Shift+M`).
    pub(crate) fn toggle_problems_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let opening = !self.problems_open;
        self.close_all_overlays(window, cx);
        if opening {
            self.problems_open = true;
            self.modal_selected_index = 0;
            self.modal_scroll.scroll_to_item(0);
            self.problems_query.update(cx, |s, cx| {
                s.set_value("", window, cx);
                s.focus(window, cx);
            });
            cx.notify();
        }
    }

    /// Collects deduplicated diagnostics across the primary and split editor panes.
    pub(crate) fn all_workspace_problems(&self, cx: &App) -> Vec<editor::ProblemItem> {
        let mut all = self.editor.read(cx).problems();
        if self.editor_split_open {
            for p in self.editor_split.read(cx).problems() {
                if !all.iter().any(|existing| {
                    existing.path == p.path
                        && existing.line == p.line
                        && existing.column == p.column
                        && existing.message == p.message
                }) {
                    all.push(p);
                }
            }
        }
        all
    }

    /// Collects deduplicated workspace diagnostics filtered by `problems_filter` and `problems_query`.
    pub(crate) fn collect_problems(&self, cx: &App) -> Vec<editor::ProblemItem> {
        let all = self.all_workspace_problems(cx);
        let q = self
            .problems_query
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
        all.into_iter()
            .filter(|p| match self.problems_filter {
                crate::ProblemsFilter::All => true,
                crate::ProblemsFilter::Errors => {
                    p.severity == gpui_component::highlighter::DiagnosticSeverity::Error
                }
                crate::ProblemsFilter::Warnings => {
                    p.severity == gpui_component::highlighter::DiagnosticSeverity::Warning
                }
            })
            .filter(|p| {
                q.is_empty()
                    || p.rel.to_ascii_lowercase().contains(&q)
                    || p.message.to_ascii_lowercase().contains(&q)
            })
            .collect()
    }

    pub(crate) fn problems_run_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = self.collect_problems(cx);
        if items.is_empty() {
            return;
        }
        let ix = self.modal_selected_index.min(items.len() - 1);
        let prob = items[ix].clone();
        self.problems_open = false;
        self.modal_selected_index = 0;
        self.open_in_editor(prob.path, Some(prob.line), Some(prob.column), window, cx);
    }

    /// Sends a targeted diagnostic-fix request to the Velum Agent in one click.
    pub(crate) fn fix_problem_with_agent(
        &mut self,
        prob: editor::ProblemItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_all_overlays(window, cx);
        if self.view != ViewKind::Chat {
            self.agent_dock_open = true;
        }
        let sev = match prob.severity {
            gpui_component::highlighter::DiagnosticSeverity::Error => "error",
            gpui_component::highlighter::DiagnosticSeverity::Warning => "warning",
            _ => "diagnostic",
        };
        let prompt = format!(
            "@{}:L{}\n\nFix this {sev} at `{}:{}:{}`:\n> {}\n\nInspect surrounding code and apply a minimal, clean fix.",
            prob.rel, prob.line, prob.rel, prob.line, prob.column, prob.message
        );
        self.composer
            .update(cx, |s, cx| s.set_value(prompt, window, cx));
        self.send(window, cx);
    }

    /// Reopens the most recently closed editor tab (`Ctrl+Shift+T`), checking
    /// the focused pane first and falling back to the split pane.
    pub(crate) fn reopen_closed_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let primary = self.active_editor();
        let reopened = primary.update(cx, |e, cx| e.reopen_closed_tab(window, cx)) || {
            let fallback = match self.focused_editor {
                EditorGroup::Primary => self.editor_split.clone(),
                EditorGroup::Secondary => self.editor.clone(),
            };
            fallback.update(cx, |e, cx| e.reopen_closed_tab(window, cx))
        };
        if reopened {
            self.view = ViewKind::Editor;
            self.sync_session_tabs_and_save(cx);
            cx.notify();
        }
    }

    pub(crate) fn inline_edit_diff_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let target = self.inline_edit_diff_ready.clone()?;
        Some(
            h_flex()
                .row_tall()
                .flex_none()
                .px_3()
                .gap_2()
                .bg(c::surface())
                .border_b_1()
                .border_color(c::green())
                .text_meta()
                .child(
                    Icon::new(IconName::CircleCheck)
                        .xsmall()
                        .text_color(c::green()),
                )
                .child(
                    div()
                        .flex_1()
                        .truncate()
                        .text_color(c::text())
                        .child(format!(
                            "Inline AI edit finished for {target} — unmodified tabs reloaded."
                        )),
                )
                .child(
                    Button::new("inline-edit-view-diff")
                        .primary()
                        .xsmall()
                        .label("View Diff")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.inline_edit_diff_ready = None;
                            this.show_view(ViewKind::Diff, cx);
                        })),
                )
                .child(
                    Button::new("inline-edit-dismiss-diff")
                        .ghost()
                        .xsmall()
                        .icon(KitIcon::X)
                        .tooltip("Dismiss")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.inline_edit_diff_ready = None;
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }
}
