//! Editor event handling, split panes, toolchains, GitHub auto-updater,
//! inline AI edits, pre-turn checkpoints, and LSP quick fixes.
use std::path::PathBuf;

use gpui::{prelude::FluentBuilder as _, *};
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
                    let summary = crate::bootstrap::format_toolchains_summary(&list);
                    this.has_gojo_place_file = has_place;
                    this.toolchains = list;
                    this.bootstrap
                        .complete_stage(crate::bootstrap::BootStage::Toolchains, summary);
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
        let before_snapshot = self
            .active_editor()
            .read(cx)
            .active_file_snapshot(cx)
            .or_else(|| {
                std::fs::read_to_string(&target.path)
                    .ok()
                    .map(|s| (target.path.clone(), s.replace("\r\n", "\n")))
            });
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
        self.inline_edit_pending_before = before_snapshot;
        self.inline_edit_diff_ready = None;
        self.inline_edit_review = None;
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
        let touched_primary = self.editor.update(cx, |e, cx| {
            e.apply_workspace_edits(edits.clone(), window, cx)
        });
        let touched_split = if self.editor_split_open {
            self.editor_split
                .update(cx, |e, cx| e.apply_workspace_edits(edits, window, cx))
        } else {
            0
        };
        if touched_primary + touched_split > 0 {
            self.notifications.push(Notification {
                tab: None,
                text: format!("Applied quick fix: {title}"),
                error: false,
            });
        }
        cx.notify();
    }

    /// Jumps to symbol definition via LSP `textDocument/definition` (`F12`).
    pub(crate) fn go_to_definition_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, lang_id, start, _)) =
            self.active_editor().read(cx).active_cursor_lsp_context(cx)
        else {
            return;
        };
        let Some(rx) = self.lsp.request_definition_target(&path, &lang_id, start) else {
            return;
        };
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some((target_path, line, col)))) = rx.await else {
                return;
            };
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.open_in_editor(target_path, Some(line), Some(col), window, cx);
                });
            });
        })
        .detach();
    }

    /// Cycles across workspace diagnostics (`F8` / `Shift+F8`).
    pub(crate) fn jump_workspace_problem(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = self.all_workspace_problems(cx);
        if items.is_empty() {
            self.notifications.push(Notification {
                tab: None,
                text: "No workspace diagnostics to jump to.".into(),
                error: false,
            });
            cx.notify();
            return;
        }
        let len = items.len();
        self.problem_jump_index = if forward {
            (self.problem_jump_index + 1) % len
        } else if self.problem_jump_index == 0 {
            len - 1
        } else {
            self.problem_jump_index - 1
        };
        let prob = items[self.problem_jump_index.min(len - 1)].clone();
        self.open_in_editor(prob.path, Some(prob.line), Some(prob.column), window, cx);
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

    /// Toggles the persistent docked bottom Problems Drawer (`Ctrl+Shift+M`).
    pub(crate) fn toggle_problems_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.terminal_open && self.bottom_drawer_tab == crate::BottomDrawerTab::Problems {
            self.terminal_open = false;
            self.problems_open = false;
            self.save_shell_preferences();
            self.restore_primary_focus(window, cx);
            cx.notify();
            return;
        }
        self.close_all_overlays(window, cx);
        self.bottom_drawer_tab = crate::BottomDrawerTab::Problems;
        self.terminal_open = true;
        self.save_shell_preferences();
        cx.notify();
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

    /// Sends a targeted diagnostic-fix request to the Velum Agent in one click
    /// without overwriting any unsent draft currently typed in the chat composer.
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
        let saved_draft = self.composer.read(cx).value().to_string();
        self.composer
            .update(cx, |s, cx| s.set_value(prompt, window, cx));
        self.send(window, cx);
        if !saved_draft.trim().is_empty() {
            self.composer
                .update(cx, |s, cx| s.set_value(saved_draft, window, cx));
        }
    }

    /// Sends all current workspace LSP errors to the Velum Agent in one batch
    /// without overwriting any unsent composer draft.
    pub(crate) fn fix_all_errors_with_agent(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let errors: Vec<editor::ProblemItem> = self
            .all_workspace_problems(cx)
            .into_iter()
            .filter(|p| p.severity == gpui_component::highlighter::DiagnosticSeverity::Error)
            .take(20)
            .collect();
        if errors.is_empty() {
            return;
        }
        if self.view != ViewKind::Chat {
            self.agent_dock_open = true;
        }
        let mut prompt = format!(
            "Fix these {} workspace compiler/LSP error(s) cleanly:\n",
            errors.len()
        );
        for err in &errors {
            prompt.push_str(&format!(
                "- `{}:{}:{}`: {}\n",
                err.rel, err.line, err.column, err.message
            ));
        }
        prompt.push_str("\nVerify each fix compiles cleanly.");
        let saved_draft = self.composer.read(cx).value().to_string();
        self.composer
            .update(cx, |s, cx| s.set_value(prompt, window, cx));
        self.send(window, cx);
        if !saved_draft.trim().is_empty() {
            self.composer
                .update(cx, |s, cx| s.set_value(saved_draft, window, cx));
        }
    }

    /// Renders the persistent docked bottom drawer (`Terminal | Problems (E / W)`).
    pub(crate) fn render_bottom_drawer(&self, cx: &mut Context<Self>) -> AnyElement {
        let active_tab = self.bottom_drawer_tab;
        let all_problems = self.all_workspace_problems(cx);
        let err_count = all_problems
            .iter()
            .filter(|p| p.severity == gpui_component::highlighter::DiagnosticSeverity::Error)
            .count();
        let warn_count = all_problems
            .iter()
            .filter(|p| p.severity == gpui_component::highlighter::DiagnosticSeverity::Warning)
            .count();
        let filtered = self.collect_problems(cx);

        let header = h_flex()
            .h(px(28.))
            .flex_none()
            .px_2()
            .gap_1p5()
            .bg(c::surface())
            .border_t_1()
            .border_b_1()
            .border_color(c::border())
            .items_center()
            .child(
                Button::new("bottom-tab-terminal")
                    .xsmall()
                    .when(active_tab == crate::BottomDrawerTab::Terminal, |b| {
                        b.primary()
                    })
                    .when(active_tab != crate::BottomDrawerTab::Terminal, |b| {
                        b.ghost()
                    })
                    .icon(IconName::SquareTerminal)
                    .label("Terminal")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.set_terminal_open(true, window, cx);
                    })),
            )
            .child(
                Button::new("bottom-tab-problems")
                    .xsmall()
                    .when(active_tab == crate::BottomDrawerTab::Problems, |b| {
                        b.primary()
                    })
                    .when(active_tab != crate::BottomDrawerTab::Problems, |b| {
                        b.ghost()
                    })
                    .icon(IconName::TriangleAlert)
                    .label(format!("Problems ({err_count}E · {warn_count}W)"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.bottom_drawer_tab = crate::BottomDrawerTab::Problems;
                        cx.notify();
                    })),
            )
            .child(div().flex_1())
            .when(active_tab == crate::BottomDrawerTab::Problems, |bar| {
                bar.child(
                    Button::new("prob-dock-all")
                        .xsmall()
                        .when(self.problems_filter == crate::ProblemsFilter::All, |b| {
                            b.primary()
                        })
                        .when(self.problems_filter != crate::ProblemsFilter::All, |b| {
                            b.ghost()
                        })
                        .label("All")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.problems_filter = crate::ProblemsFilter::All;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("prob-dock-err")
                        .xsmall()
                        .when(self.problems_filter == crate::ProblemsFilter::Errors, |b| {
                            b.primary()
                        })
                        .when(self.problems_filter != crate::ProblemsFilter::Errors, |b| {
                            b.ghost()
                        })
                        .label(format!("Errors ({err_count})"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.problems_filter = crate::ProblemsFilter::Errors;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("prob-dock-warn")
                        .xsmall()
                        .when(
                            self.problems_filter == crate::ProblemsFilter::Warnings,
                            |b| b.primary(),
                        )
                        .when(
                            self.problems_filter != crate::ProblemsFilter::Warnings,
                            |b| b.ghost(),
                        )
                        .label(format!("Warnings ({warn_count})"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.problems_filter = crate::ProblemsFilter::Warnings;
                            cx.notify();
                        })),
                )
                .when(err_count > 0, |b| {
                    b.child(
                        Button::new("prob-dock-fix-all")
                            .primary()
                            .xsmall()
                            .icon(IconName::Bot)
                            .label("Fix All Errors")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.fix_all_errors_with_agent(window, cx);
                            })),
                    )
                })
            })
            .child(
                Button::new("bottom-drawer-close")
                    .ghost()
                    .xsmall()
                    .icon(KitIcon::X)
                    .tooltip("Close bottom drawer (Ctrl+`)")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.terminal_open = false;
                        this.save_shell_preferences();
                        this.restore_primary_focus(window, cx);
                        cx.notify();
                    })),
            );

        let body: AnyElement = match active_tab {
            crate::BottomDrawerTab::Terminal => match &self.terminal {
                Some(dock) => dock.clone().into_any_element(),
                None => div().flex_1().bg(c::bg()).into_any_element(),
            },
            crate::BottomDrawerTab::Problems => v_flex()
                .id("bottom-problems-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .bg(c::bg())
                .p_2()
                .gap_1()
                .when(filtered.is_empty(), |d| {
                    d.child(
                        div()
                            .px_2()
                            .py_3()
                            .text_meta()
                            .text_color(c::text_muted())
                            .child("No workspace diagnostics — clean build!"),
                    )
                })
                .children(
                    filtered
                        .into_iter()
                        .take(120)
                        .enumerate()
                        .map(|(ix, prob)| {
                            let is_err = prob.severity
                                == gpui_component::highlighter::DiagnosticSeverity::Error;
                            let badge_color = if is_err { c::red() } else { c::yellow() };
                            let jump_path = prob.path.clone();
                            let jump_line = prob.line;
                            let jump_col = prob.column;
                            let prob_for_fix = prob.clone();
                            h_flex()
                                .id(("dock-prob-row", ix))
                                .px_2()
                                .py_1()
                                .gap_2()
                                .radius_control()
                                .cursor_pointer()
                                .hover(|s| s.bg(c::element_hover()))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_in_editor(
                                        jump_path.clone(),
                                        Some(jump_line),
                                        Some(jump_col),
                                        window,
                                        cx,
                                    );
                                }))
                                .child(
                                    div()
                                        .size(px(7.))
                                        .rounded_full()
                                        .bg(badge_color)
                                        .flex_none(),
                                )
                                .child(
                                    div()
                                        .font_family(crate::MONO)
                                        .text_meta()
                                        .text_color(c::accent())
                                        .flex_none()
                                        .child(format!(
                                            "{}:{}:{}",
                                            prob.rel, prob.line, prob.column
                                        )),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_label()
                                        .text_color(c::text())
                                        .child(prob.message),
                                )
                                .child(
                                    Button::new(("dock-prob-fix", ix))
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Bot)
                                        .label("Fix")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.fix_problem_with_agent(
                                                prob_for_fix.clone(),
                                                window,
                                                cx,
                                            );
                                        })),
                                )
                        }),
                )
                .into_any_element(),
        };

        v_flex()
            .size_full()
            .bg(c::bg())
            .child(header)
            .child(body)
            .into_any_element()
    }

    /// Re-computes inline edit hunks after accepting/rejecting one hunk.
    fn refresh_inline_edit_hunks(&mut self) {
        let Some(rev) = self.inline_edit_review.as_mut() else {
            return;
        };
        let after = std::fs::read_to_string(&rev.path)
            .map(|s| s.replace("\r\n", "\n"))
            .unwrap_or_default();
        rev.hunks = editor::compute_inline_hunks(&rev.before_text, &after);
        if rev.hunks.is_empty() {
            self.inline_edit_review = None;
            self.inline_edit_diff_ready = None;
        } else if rev.selected_hunk >= rev.hunks.len() {
            rev.selected_hunk = rev.hunks.len() - 1;
        }
    }

    pub(crate) fn inline_edit_reject_selected_hunk(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(rev) = self.inline_edit_review.clone() else {
            return;
        };
        let Some(hunk) = rev.hunks.get(rev.selected_hunk).cloned() else {
            return;
        };
        let current = std::fs::read_to_string(&rev.path)
            .map(|s| s.replace("\r\n", "\n"))
            .unwrap_or_default();
        let reverted = crate::diff_view::revert_hunk_in_text(&current, &hunk);
        self.editor.update(cx, |e, cx| {
            e.replace_file_text(&rev.path, reverted.clone(), true, window, cx);
        });
        if self.editor_split_open {
            self.editor_split.update(cx, |e, cx| {
                e.replace_file_text(&rev.path, reverted, false, window, cx);
            });
        }
        self.refresh_inline_edit_hunks();
        cx.notify();
    }

    pub(crate) fn inline_edit_accept_selected_hunk(&mut self, cx: &mut Context<Self>) {
        let Some(rev) = self.inline_edit_review.as_mut() else {
            return;
        };
        if let Some(hunk) = rev.hunks.get(rev.selected_hunk).cloned() {
            // Splice accepted hunk forward into `before_text` so it leaves the pending hunk set.
            let trailing = rev.before_text.ends_with('\n');
            let mut lines: Vec<String> = if rev.before_text.is_empty() {
                Vec::new()
            } else {
                rev.before_text.lines().map(str::to_owned).collect()
            };
            if hunk.old_count == 0 {
                let at = hunk.old_start.min(lines.len());
                lines.splice(at..at, hunk.added_lines.iter().cloned());
            } else {
                let start = hunk.old_start.saturating_sub(1).min(lines.len());
                let end = (start + hunk.old_count).min(lines.len());
                lines.splice(start..end, hunk.added_lines.iter().cloned());
            }
            let mut updated_before = lines.join("\n");
            if trailing && !updated_before.is_empty() {
                updated_before.push('\n');
            }
            rev.before_text = updated_before;
        }
        self.refresh_inline_edit_hunks();
        cx.notify();
    }

    pub(crate) fn inline_edit_reject_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rev) = self.inline_edit_review.take() else {
            self.inline_edit_diff_ready = None;
            cx.notify();
            return;
        };
        self.editor.update(cx, |e, cx| {
            e.replace_file_text(&rev.path, rev.before_text.clone(), true, window, cx);
        });
        if self.editor_split_open {
            self.editor_split.update(cx, |e, cx| {
                e.replace_file_text(&rev.path, rev.before_text, false, window, cx);
            });
        }
        self.inline_edit_diff_ready = None;
        self.notifications.push(Notification {
            tab: None,
            text: format!("Reverted inline AI edit in {}.", rev.display_ref),
            error: false,
        });
        cx.notify();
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
        if let Some(rev) = self.inline_edit_review.clone() {
            let total = rev.hunks.len();
            let idx = rev.selected_hunk.min(total.saturating_sub(1));
            let focus_line = rev
                .hunks
                .get(idx)
                .map(|h| h.focus_line_1based())
                .unwrap_or(1);
            let added: usize = rev.hunks.iter().map(|h| h.added_lines.len()).sum();
            let removed: usize = rev.hunks.iter().map(|h| h.removed_lines.len()).sum();
            let path = rev.path.clone();
            return Some(
                h_flex()
                    .row_tall()
                    .flex_none()
                    .px_3()
                    .gap_1p5()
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
                                "Ctrl+K Review: {} (+{added}/-{removed} · Hunk {}/{total} @ L{focus_line})",
                                rev.display_ref,
                                idx + 1
                            )),
                    )
                    .when(total > 1, |bar| {
                        let p_prev = path.clone();
                        let p_next = path.clone();
                        bar.child(
                            Button::new("inline-hunk-prev")
                                .ghost()
                                .xsmall()
                                .label("Prev")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let line = if let Some(r) = this.inline_edit_review.as_mut() {
                                        let len = r.hunks.len();
                                        r.selected_hunk = if r.selected_hunk == 0 {
                                            len.saturating_sub(1)
                                        } else {
                                            r.selected_hunk - 1
                                        };
                                        r.hunks.get(r.selected_hunk).map(|h| h.focus_line_1based())
                                    } else {
                                        None
                                    };
                                    this.open_in_editor(p_prev.clone(), line, Some(1), window, cx);
                                })),
                        )
                        .child(
                            Button::new("inline-hunk-next")
                                .ghost()
                                .xsmall()
                                .label("Next")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let line = if let Some(r) = this.inline_edit_review.as_mut() {
                                        let len = r.hunks.len().max(1);
                                        r.selected_hunk = (r.selected_hunk + 1) % len;
                                        r.hunks.get(r.selected_hunk).map(|h| h.focus_line_1based())
                                    } else {
                                        None
                                    };
                                    this.open_in_editor(p_next.clone(), line, Some(1), window, cx);
                                })),
                        )
                    })
                    .child(
                        Button::new("inline-hunk-accept")
                            .primary()
                            .xsmall()
                            .label("Accept Hunk")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.inline_edit_accept_selected_hunk(cx);
                            })),
                    )
                    .child(
                        Button::new("inline-hunk-reject")
                            .ghost()
                            .xsmall()
                            .label("Reject Hunk")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.inline_edit_reject_selected_hunk(window, cx);
                            })),
                    )
                    .child(
                        Button::new("inline-accept-all")
                            .ghost()
                            .xsmall()
                            .label("Accept All")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.inline_edit_review = None;
                                this.inline_edit_diff_ready = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("inline-reject-all")
                            .ghost()
                            .xsmall()
                            .label("Reject All")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.inline_edit_reject_all(window, cx);
                            })),
                    )
                    .child(
                        Button::new("inline-edit-view-diff")
                            .ghost()
                            .xsmall()
                            .label("Diff")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_view(ViewKind::Diff, cx);
                            })),
                    )
                    .into_any_element(),
            );
        }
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
