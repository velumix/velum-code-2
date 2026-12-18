//! Workspace navigation: opening files, outline sync, split preview,
//! recent workspaces, Go-to-Line, Quick Open, Go-to-Symbol, Git branches,
//! and capture-phase keyboard overlay handling.
use std::path::{Path, PathBuf};

use gpui::*;

use crate::diff_view;
use crate::editor;
use crate::explorer::{self, OutlineSymbol};
use crate::lsp;
use crate::notebook;
use crate::preview;
use crate::workspace::record_recent_workspace;
use crate::{Notification, SidebarMode, SymbolMode, ViewKind, Workspace};

impl Workspace {
    pub(crate) fn open_workspace_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.view.is_studio_panel() {
            self.view = ViewKind::Editor;
        }
        self.sidebar_open = true;
        self.sidebar_mode = SidebarMode::Search;
        self.save_shell_preferences();
        self.search_panel
            .update(cx, |s, cx| s.focus_input(window, cx));
        cx.notify();
    }

    pub(crate) fn open_workspace_replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.view.is_studio_panel() {
            self.view = ViewKind::Editor;
        }
        self.sidebar_open = true;
        self.sidebar_mode = SidebarMode::Search;
        self.save_shell_preferences();
        self.search_panel
            .update(cx, |s, cx| s.focus_replace(window, cx));
        cx.notify();
    }

    pub(crate) fn open_in_editor(
        &mut self,
        path: PathBuf,
        row: Option<u32>,
        col: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.view = ViewKind::Editor;
        if notebook::is_notebook_path(&path) {
            self.view = ViewKind::Notebook;
            self.notebook
                .update(cx, |nb, cx| nb.open_file(path, window, cx));
            cx.notify();
            return;
        }
        if preview::is_image_path(&path) {
            self.preview_open = true;
            self.preview.update(cx, |p, cx| {
                p.set_obscured(false, cx);
                p.open_image(path, cx);
            });
            cx.notify();
            return;
        }
        if preview::is_audio_path(&path) {
            self.preview_open = true;
            self.preview.update(cx, |p, cx| {
                p.set_obscured(false, cx);
                p.open_audio(path, cx);
            });
            cx.notify();
            return;
        }
        if crate::gpu_viewport::is_model_path(&path) {
            self.preview_open = true;
            self.preview.update(cx, |p, cx| {
                p.set_obscured(false, cx);
                p.open_model(path, cx);
            });
            cx.notify();
            return;
        }
        let open_wgsl_preview = crate::gpu_viewport::is_wgsl_path(&path)
            .then(|| std::fs::read_to_string(&path).ok())
            .flatten()
            .map(|src| (path.clone(), src));
        self.active_editor()
            .update(cx, |e, cx| e.open_file(path, row, col, window, cx));
        if let Some((wgsl_path, src)) = open_wgsl_preview {
            self.preview_open = true;
            self.preview.update(cx, |p, cx| {
                p.set_obscured(false, cx);
                p.open_wgsl(wgsl_path, src, cx);
            });
        }
        cx.notify();
    }

    /// Closes every tab at or below `path` in both editor splits (used after
    /// the explorer deletes or renames something on disk).
    pub(crate) fn close_editor_paths(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for editor in [self.editor.clone(), self.editor_split.clone()] {
            loop {
                let tabs = editor.read(cx).open_tab_paths();
                let Some(ix) = tabs
                    .iter()
                    .position(|tab| tab == path || tab.starts_with(path))
                else {
                    break;
                };
                editor.update(cx, |e, cx| e.close_tab(ix, window, cx));
            }
        }
    }

    /// Re-points open tabs after the explorer renames a file or directory:
    /// matching tabs close and reopen at the mapped path.
    pub(crate) fn handle_path_renamed(
        &mut self,
        from: &Path,
        to: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut reopen = Vec::new();
        for editor in [self.editor.clone(), self.editor_split.clone()] {
            loop {
                let tabs = editor.read(cx).open_tab_paths();
                let Some((ix, tab)) = tabs
                    .iter()
                    .enumerate()
                    .find(|(_, tab)| *tab == from || tab.starts_with(from))
                else {
                    break;
                };
                let mapped = to.join(tab.strip_prefix(from).unwrap_or(std::path::Path::new("")));
                if mapped.is_file() {
                    reopen.push(mapped);
                }
                editor.update(cx, |e, cx| e.close_tab(ix, window, cx));
            }
        }
        for path in reopen {
            self.open_in_editor(path, None, None, window, cx);
        }
        self.refresh_outline(cx);
    }

    /// Pulls fresh document symbols for the focused editor's file into the
    /// docked Outline panel.
    pub(crate) fn refresh_outline(&mut self, cx: &mut Context<Self>) {
        let active_status = self.active_editor().read(cx).active_status(cx);
        let Some(status) = active_status else {
            self.explorer
                .update(cx, |e, cx| e.set_outline(None, Vec::new(), cx));
            return;
        };
        let path = status.path.clone();
        let Some(rx) = self
            .lsp
            .request_document_symbols(&status.path, status.language.id)
        else {
            self.explorer.update(cx, |e, cx| {
                e.set_outline(Some(path.clone()), Vec::new(), cx)
            });
            return;
        };
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                let symbols = match result {
                    Ok(items) => items
                        .into_iter()
                        .map(|s| OutlineSymbol {
                            name: s.name.into(),
                            kind: s.kind.into(),
                            line: s.line,
                            column: s.column,
                        })
                        .collect(),
                    Err(_) => Vec::new(),
                };
                this.explorer
                    .update(cx, |e, cx| e.set_outline(Some(path.clone()), symbols, cx));
            });
        })
        .detach();
    }

    pub(crate) fn open_file_preview(
        &mut self,
        path: PathBuf,
        content: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.view = ViewKind::Editor;
        self.preview_open = true;
        self.preview.update(cx, |p, cx| {
            p.set_obscured(false, cx);
            if preview::is_image_path(&path) {
                p.open_image(path, cx);
            } else if preview::is_audio_path(&path) {
                p.open_audio(path, cx);
            } else if crate::gpu_viewport::is_model_path(&path) {
                p.open_model(path, cx);
            } else if crate::gpu_viewport::is_wgsl_path(&path) {
                p.open_wgsl(path, content, cx);
            } else if preview::is_markdown_path(&path) {
                p.open_markdown(path, content, cx);
            } else if preview::is_html_path(&path) {
                p.open_html_file(&path, window, cx);
            } else {
                let url = p.current_web_url();
                p.open_web(url, window, cx);
            }
        });
        cx.notify();
    }

    pub(crate) fn toggle_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.preview_open && self.view == ViewKind::Editor {
            self.preview_open = false;
            self.preview.update(cx, |p, cx| {
                p.stop_audio(cx);
                p.set_obscured(true, cx);
            });
            cx.notify();
            return;
        }
        if let Some((path, content)) = self.active_editor().read(cx).active_file_snapshot(cx) {
            if preview::is_markdown_path(&path)
                || preview::is_html_path(&path)
                || preview::is_audio_path(&path)
                || crate::gpu_viewport::is_wgsl_path(&path)
            {
                self.open_file_preview(path, content, window, cx);
                return;
            }
        }
        self.view = ViewKind::Editor;
        self.preview_open = true;
        self.preview.update(cx, |p, cx| {
            p.set_obscured(false, cx);
            let url = p.current_web_url();
            p.open_web(url, window, cx);
        });
        cx.notify();
    }

    pub(crate) fn open_gpu_playground(&mut self, cx: &mut Context<Self>) {
        self.view = ViewKind::Editor;
        self.preview_open = true;
        if let Some((path, content)) = self.active_editor().read(cx).active_file_snapshot(cx) {
            if crate::gpu_viewport::is_wgsl_path(&path) {
                self.preview.update(cx, |p, cx| {
                    p.set_obscured(false, cx);
                    p.open_wgsl(path, content, cx);
                });
                cx.notify();
                return;
            }
        }
        self.preview.update(cx, |p, cx| {
            p.set_obscured(false, cx);
            p.open_gpu_playground(cx);
        });
        cx.notify();
    }

    pub(crate) fn save_active_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.view == ViewKind::Notebook {
            self.notebook.update(cx, |nb, cx| nb.save(cx));
            return;
        }
        let format_on_save = self.format_on_save;
        self.active_editor().update(cx, |e, cx| {
            e.save_active_with_format(format_on_save, window, cx)
        });
    }

    pub(crate) fn save_all_files(&mut self, cx: &mut Context<Self>) {
        self.editor.update(cx, |e, cx| e.save_all(cx));
        self.editor_split.update(cx, |e, cx| e.save_all(cx));
        if self.notebook.read(cx).is_dirty() {
            self.notebook.update(cx, |nb, cx| nb.save(cx));
        }
    }

    /// Whether the right Agent Dock is currently visible on screen. Wide
    /// multi-column studio panels auto-tuck the dock until explicitly toggled
    /// open while viewing that studio.
    pub(crate) fn is_agent_dock_visible(&self) -> bool {
        if self.view == ViewKind::Chat {
            return false;
        }
        if self.view.auto_tucks_agent_dock() {
            self.studio_agent_dock_override == Some(self.view)
        } else {
            self.agent_dock_open
        }
    }

    /// Ensures the right Agent Dock is visible alongside the current non-Chat view,
    /// including wide multi-column studio panels that normally auto-tuck it.
    pub(crate) fn reveal_agent_dock(&mut self) {
        if self.view != ViewKind::Chat {
            self.agent_dock_open = true;
            if self.view.auto_tucks_agent_dock() {
                self.studio_agent_dock_override = Some(self.view);
            }
        }
    }

    pub(crate) fn toggle_agent_dock(&mut self, cx: &mut Context<Self>) {
        if self.view == ViewKind::Chat {
            self.view = ViewKind::Editor;
            self.agent_dock_open = true;
            self.studio_agent_dock_override = None;
        } else if self.view.auto_tucks_agent_dock() {
            if self.studio_agent_dock_override == Some(self.view) {
                self.studio_agent_dock_override = None;
            } else {
                self.studio_agent_dock_override = Some(self.view);
                self.agent_dock_open = true;
            }
        } else {
            self.agent_dock_open = !self.agent_dock_open;
        }
        self.save_shell_preferences();
        cx.notify();
    }

    pub(crate) fn pick_file_to_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Open file in editor".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(chosen))) = paths.await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                for path in chosen {
                    this.open_in_editor(path, None, None, window, cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn choose_workspace_folder(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open project folder".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(mut chosen))) = paths.await else {
                return;
            };
            let Some(dir) = chosen.pop() else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.switch_workspace_to(dir.display().to_string(), cx);
            });
        })
        .detach();
    }

    pub(crate) fn toggle_workspace_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let opening = !self.workspace_menu_open;
        self.close_all_overlays(window, cx);
        self.workspace_menu_open = opening;
        cx.notify();
    }

    pub(crate) fn switch_workspace_to(&mut self, dir: String, cx: &mut Context<Self>) {
        self.workspace_menu_open = false;
        if !std::path::Path::new(&dir).is_dir() {
            self.notifications.push(Notification {
                tab: None,
                text: format!("Workspace folder no longer exists: {dir}"),
                error: true,
            });
            self.remove_recent_workspace(&dir, cx);
            return;
        }
        self.workspace_override = Some(dir.clone());
        record_recent_workspace(&mut self.recent_workspaces, &dir);
        self.save_shell_preferences();
        self.sync_workspace_views(cx);
        // The chat's sessions stay bound to their creation folder, so move
        // the visible chat to the new folder too.
        self.retarget_chat_to_workspace(&dir, cx);
        self.load_board(cx);
        self.load_memory(cx);
        cx.notify();
    }

    pub(crate) fn remove_recent_workspace(&mut self, dir: &str, cx: &mut Context<Self>) {
        self.recent_workspaces
            .retain(|p| !p.eq_ignore_ascii_case(dir));
        self.save_shell_preferences();
        cx.notify();
    }

    pub(crate) fn open_goto_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_all_overlays(window, cx);
        self.goto_line_open = true;
        self.goto_line_query.update(cx, |s, cx| {
            s.set_value("", window, cx);
            s.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn close_goto_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.goto_line_open = false;
        self.goto_line_query
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.restore_primary_focus(window, cx);
        cx.notify();
    }

    pub(crate) fn submit_goto_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.goto_line_query.read(cx).value().to_string();
        let Some((line, col)) = editor::parse_goto_line(&raw) else {
            return;
        };
        self.close_goto_line(window, cx);
        self.view = ViewKind::Editor;
        self.active_editor()
            .update(cx, |e, cx| e.jump_active(line, col, window, cx));
        cx.notify();
    }

    pub(crate) fn is_terminal_focused(&self, window: &Window, cx: &App) -> bool {
        self.terminal_open
            && self
                .terminal
                .as_ref()
                .is_some_and(|dock| dock.read(cx).is_focused(window, cx))
    }

    pub(crate) fn restore_primary_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        match self.view {
            ViewKind::Editor => {
                self.active_editor()
                    .update(cx, |e, cx| e.focus_active(window, cx));
            }
            ViewKind::Chat => {
                self.composer.update(cx, |s, cx| s.focus(window, cx));
            }
            _ => {}
        }
    }

    pub(crate) fn has_any_overlay_open(&self) -> bool {
        self.quick_open_open
            || self.symbol_picker_open
            || self.palette_open
            || self.inline_edit_open
            || self.goto_line_open
            || self.quick_fix_open
            || self.references_open
            || self.branch_menu_open
            || self.title_tools_menu_open
            || self.activity_more_menu_open
            || self.workspace_menu_open
            || self.notifications_open
            || self.more_menu
            || self.thread_picker_open
            || self.chat_title_editing
            || self.model_menu
            || self.usage_menu
            || self.skills_menu
            || self.beads_hub.chat_drawer_open
            || self.beads_hub.handoff_draft.is_some()
            || self.kernel_picker_open
            || self.ext_quick_pick.is_some()
            || self.ext_input_box.is_some()
            || self.ext_message.is_some()
            || self.bootstrap.is_active()
    }

    pub(crate) fn close_all_overlays(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let was_open = self.has_any_overlay_open();
        self.quick_open_open = false;
        self.symbol_picker_open = false;
        self.palette_open = false;
        self.inline_edit_open = false;
        self.inline_edit_target = None;
        self.goto_line_open = false;
        self.quick_fix_open = false;
        self.references_open = false;
        self.branch_menu_open = false;
        self.title_tools_menu_open = false;
        self.activity_more_menu_open = false;
        self.workspace_menu_open = false;
        self.notifications_open = false;
        self.more_menu = false;
        self.thread_picker_open = false;
        self.chat_title_editing = false;
        self.cancel_ext_host_modals(window, cx);
        self.model_menu = false;
        self.usage_menu = false;
        self.skills_menu = false;
        self.beads_hub.chat_drawer_open = false;
        if self.beads_hub.handoff_draft.take().is_some() {
            self.beads_hub
                .handoff_note_input
                .update(cx, |s, cx| s.set_value("", window, cx));
        }
        self.modal_selected_index = 0;
        self.editor.update(cx, |e, cx| e.close_tab_context_menu(cx));
        self.editor_split
            .update(cx, |e, cx| e.close_tab_context_menu(cx));
        self.explorer.update(cx, |e, cx| e.close_context_menu(cx));
        self.quick_open_query
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.symbol_picker_query
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.palette_query
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.goto_line_query
            .update(cx, |s, cx| s.set_value("", window, cx));
        if was_open {
            self.restore_primary_focus(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn handle_modal_capture_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.bootstrap.is_active() {
            if matches!(event.keystroke.key.as_str(), "escape" | "space" | "enter") {
                self.skip_bootstrap(cx);
            }
            cx.stop_propagation();
            return;
        }
        if !self.has_any_overlay_open() {
            if event.keystroke.key == "escape" {
                if self.view == ViewKind::Chat
                    && self.threads.get(self.active).is_some_and(|t| t.running)
                {
                    self.stop(cx);
                    cx.stop_propagation();
                } else if self.view == ViewKind::Editor {
                    self.editor.update(cx, |e, cx| e.dismiss_signature_help(cx));
                    self.editor_split
                        .update(cx, |e, cx| e.dismiss_signature_help(cx));
                }
            }
            return;
        }
        let key = event.keystroke.key.as_str();
        if key == "escape" {
            self.close_all_overlays(window, cx);
            cx.stop_propagation();
            return;
        }
        if key == "enter" && self.quick_fix_open {
            if !self.quick_fix_items.is_empty() {
                let ix = self
                    .modal_selected_index
                    .min(self.quick_fix_items.len() - 1);
                self.apply_quick_fix(ix, window, cx);
                cx.stop_propagation();
            }
            return;
        }
        if key == "enter" && self.references_open {
            if !self.references_items.is_empty() {
                let ix = self
                    .modal_selected_index
                    .min(self.references_items.len() - 1);
                self.jump_reference(ix, window, cx);
                cx.stop_propagation();
            }
            return;
        }
        if key == "space"
            && self
                .ext_quick_pick
                .as_ref()
                .is_some_and(|qp| qp.can_pick_many)
        {
            if let Some(qp) = self.ext_quick_pick.as_mut() {
                let selectable: Vec<usize> = qp
                    .items
                    .iter()
                    .filter(|item| !item.separator)
                    .map(|item| item.index)
                    .collect();
                if !selectable.is_empty() {
                    let chosen = selectable[self.modal_selected_index.min(selectable.len() - 1)];
                    if let Some(pos) = qp.selected_indices.iter().position(|&v| v == chosen) {
                        qp.selected_indices.remove(pos);
                    } else {
                        qp.selected_indices.push(chosen);
                    }
                    cx.stop_propagation();
                    cx.notify();
                }
            }
            return;
        }
        if key == "enter" && self.ext_quick_pick.is_some() {
            if let Some(qp) = self.ext_quick_pick.clone() {
                if qp.can_pick_many {
                    let mut indices = qp.selected_indices;
                    if indices.is_empty() {
                        let selectable: Vec<usize> = qp
                            .items
                            .iter()
                            .filter(|item| !item.separator)
                            .map(|item| item.index)
                            .collect();
                        if !selectable.is_empty() {
                            indices.push(
                                selectable[self.modal_selected_index.min(selectable.len() - 1)],
                            );
                        }
                    }
                    self.ext_quick_pick = None;
                    self.modal_selected_index = 0;
                    self.ext_host.reply_ui(
                        qp.id,
                        serde_json::json!({ "cancelled": false, "indices": indices }),
                    );
                    self.restore_primary_focus(window, cx);
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                let selectable: Vec<usize> = qp
                    .items
                    .iter()
                    .filter(|item| !item.separator)
                    .map(|item| item.index)
                    .collect();
                if !selectable.is_empty() {
                    let chosen = selectable[self.modal_selected_index.min(selectable.len() - 1)];
                    self.ext_quick_pick = None;
                    self.modal_selected_index = 0;
                    self.ext_host.reply_ui(
                        qp.id,
                        serde_json::json!({ "cancelled": false, "index": chosen }),
                    );
                    self.restore_primary_focus(window, cx);
                    cx.stop_propagation();
                    cx.notify();
                }
            }
            return;
        }
        if key != "up" && key != "down" {
            return;
        }
        let count = if self.quick_open_open {
            if self.quick_open_query.read(cx).value().starts_with(':') {
                1
            } else {
                self.quick_open_matches(cx).len()
            }
        } else if self.symbol_picker_open {
            let q = self.symbol_picker_query.read(cx).value().to_string();
            lsp::filter_symbols(&self.symbol_items, &q, 24).len()
        } else if self.palette_open {
            self.palette_visible_count(cx)
        } else if self.branch_menu_open {
            self.filtered_branches(cx).len()
        } else if self.quick_fix_open {
            self.quick_fix_items.len()
        } else if self.references_open {
            self.references_items.len()
        } else if let Some(qp) = &self.ext_quick_pick {
            qp.items.iter().filter(|item| !item.separator).count()
        } else {
            return;
        };
        if count == 0 {
            return;
        }
        if key == "down" {
            self.modal_selected_index = (self.modal_selected_index + 1) % count;
        } else {
            self.modal_selected_index = if self.modal_selected_index == 0 {
                count - 1
            } else {
                self.modal_selected_index - 1
            };
        }
        self.modal_scroll.scroll_to_item(self.modal_selected_index);
        cx.stop_propagation();
        cx.notify();
    }

    pub(crate) fn open_palette_with_query(
        &mut self,
        initial_query: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_all_overlays(window, cx);
        self.palette_open = true;
        self.modal_selected_index = 0;
        self.modal_scroll.scroll_to_item(0);
        self.palette_query.update(cx, |s, cx| {
            s.set_value(initial_query, window, cx);
            s.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn open_quick_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_all_overlays(window, cx);
        self.quick_open_open = true;
        self.modal_selected_index = 0;
        self.modal_scroll.scroll_to_item(0);
        self.quick_open_query.update(cx, |s, cx| {
            s.set_value("", window, cx);
            s.focus(window, cx);
        });
        if self.workspace_files.is_empty() && !self.quick_open_loading {
            self.refresh_file_index(cx);
        }
        cx.notify();
    }

    pub(crate) fn open_symbol_picker(
        &mut self,
        mode: SymbolMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_symbol_picker_with_query(mode, String::new(), window, cx);
    }

    pub(crate) fn open_symbol_picker_with_query(
        &mut self,
        mode: SymbolMode,
        initial_query: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_all_overlays(window, cx);
        self.symbol_picker_open = true;
        self.symbol_picker_mode = mode;
        self.modal_selected_index = 0;
        self.modal_scroll.scroll_to_item(0);
        self.symbol_picker_query.update(cx, |s, cx| {
            s.set_value(initial_query, window, cx);
            s.focus(window, cx);
        });
        self.query_symbols(cx);
        cx.notify();
    }

    pub(crate) fn close_symbol_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.symbol_picker_open = false;
        self.symbol_picker_query
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.restore_primary_focus(window, cx);
        cx.notify();
    }

    pub(crate) fn query_symbols(&mut self, cx: &mut Context<Self>) {
        let active_status = self.active_editor().read(cx).active_status(cx);
        let rx = match self.symbol_picker_mode {
            SymbolMode::Document => {
                let Some(status) = active_status else {
                    self.symbol_items.clear();
                    self.symbol_loading = false;
                    cx.notify();
                    return;
                };
                self.lsp
                    .request_document_symbols(&status.path, status.language.id)
            }
            SymbolMode::Workspace => {
                let query = self.symbol_picker_query.read(cx).value().trim().to_owned();
                let preferred = active_status.as_ref().map(|s| s.language.id);
                self.lsp.request_workspace_symbols(preferred, query)
            }
        };
        let Some(rx) = rx else {
            self.symbol_items.clear();
            self.symbol_loading = false;
            cx.notify();
            return;
        };
        self.symbol_loading = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.symbol_loading = false;
                if let Ok(items) = result {
                    this.symbol_items = items;
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn symbol_picker_run_selected(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let query = self.symbol_picker_query.read(cx).value().to_string();
        let matches = lsp::filter_symbols(&self.symbol_items, &query, 24);
        let chosen = if matches.is_empty() {
            None
        } else {
            let ix = self.modal_selected_index.min(matches.len() - 1);
            Some(matches[ix].clone())
        };
        self.close_symbol_picker(window, cx);
        if let Some(sym) = chosen {
            self.open_in_editor(sym.path, Some(sym.line), Some(sym.column), window, cx);
        }
    }

    pub(crate) fn toggle_branch_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.branch_menu_open {
            self.close_branch_menu(window, cx);
            return;
        }
        self.close_all_overlays(window, cx);
        self.branch_menu_open = true;
        self.branch_error = None;
        self.modal_selected_index = 0;
        self.modal_scroll.scroll_to_item(0);
        self.branch_input.update(cx, |s, cx| {
            s.set_value("", window, cx);
            s.focus(window, cx);
        });
        let workspace = self.workspace_path();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(diff_view::list_branches(&workspace));
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(branches) => this.branches = branches,
                    Err(err) => this.branch_error = Some(err),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn close_branch_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.branch_menu_open = false;
        self.branch_error = None;
        self.branch_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.restore_primary_focus(window, cx);
        cx.notify();
    }

    pub(crate) fn checkout_git_branch(
        &mut self,
        branch: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let workspace = self.workspace_path();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(diff_view::checkout_branch(&workspace, &branch));
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(_) => {
                    this.close_branch_menu(window, cx);
                    this.load_branch(cx);
                    this.diff_panel.update(cx, |d, cx| d.refresh(cx));
                    this.explorer.update(cx, |e, cx| e.refresh(cx));
                }
                Err(err) => {
                    this.branch_error = Some(err);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn filtered_branches(&self, cx: &App) -> Vec<diff_view::GitBranch> {
        let filter = self
            .branch_input
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
        self.branches
            .iter()
            .filter(|br| filter.is_empty() || br.name.to_ascii_lowercase().contains(&filter))
            .cloned()
            .collect()
    }

    pub(crate) fn branch_menu_run_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let filtered = self.filtered_branches(cx);
        if !filtered.is_empty() {
            let ix = self.modal_selected_index.min(filtered.len() - 1);
            let branch = &filtered[ix];
            if branch.is_current {
                self.close_branch_menu(window, cx);
            } else {
                self.checkout_git_branch(branch.name.clone(), window, cx);
            }
        } else {
            self.create_new_branch(window, cx);
        }
    }

    pub(crate) fn create_new_branch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.branch_input.read(cx).value().trim().to_owned();
        if name.is_empty() {
            return;
        }
        let workspace = self.workspace_path();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(diff_view::create_branch(&workspace, &name));
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(_) => {
                    this.close_branch_menu(window, cx);
                    this.load_branch(cx);
                    this.diff_panel.update(cx, |d, cx| d.refresh(cx));
                    this.explorer.update(cx, |e, cx| e.refresh(cx));
                }
                Err(err) => {
                    this.branch_error = Some(err);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn close_quick_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.quick_open_open = false;
        self.quick_open_query
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.restore_primary_focus(window, cx);
        cx.notify();
    }

    pub(crate) fn quick_open_matches(&self, cx: &App) -> Vec<&explorer::IndexedFile> {
        let query = self.quick_open_query.read(cx).value().to_string();
        if query.trim().is_empty() {
            let mut open_tabs = self.editor.read(cx).open_tab_paths();
            open_tabs.extend(self.editor_split.read(cx).open_tab_paths());
            explorer::filter_files_with_priority(&self.workspace_files, "", &open_tabs, 18)
        } else {
            explorer::filter_files(&self.workspace_files, &query, 18)
        }
    }

    pub(crate) fn quick_open_run_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw_query = self.quick_open_query.read(cx).value().to_string();
        if raw_query.trim_start().starts_with(':') {
            let target = crate::editor::parse_goto_line(&raw_query);
            self.close_quick_open(window, cx);
            if let Some((line, col)) = target {
                self.view = ViewKind::Editor;
                self.active_editor()
                    .update(cx, |e, cx| e.jump_active(line, col, window, cx));
                cx.notify();
            }
            return;
        }
        let chosen = {
            let matches = self.quick_open_matches(cx);
            if matches.is_empty() {
                None
            } else {
                let ix = self.modal_selected_index.min(matches.len() - 1);
                Some(matches[ix].path.clone())
            }
        };
        self.close_quick_open(window, cx);
        if let Some(path) = chosen {
            self.open_in_editor(path, None, None, window, cx);
        }
    }

    pub(crate) fn refresh_file_index(&mut self, cx: &mut Context<Self>) {
        if self.file_index_in_flight {
            self.file_index_dirty = true;
            return;
        }
        self.file_index_in_flight = true;
        self.file_index_dirty = false;
        let root = PathBuf::from(self.workspace_path());
        self.quick_open_loading = true;
        let task = cx
            .background_executor()
            .spawn(async move { explorer::index_workspace_files(&root) });
        cx.spawn(async move |this, cx| {
            let files = task.await;
            let _ = this.update(cx, |this, cx| {
                this.file_index_in_flight = false;
                let count = files.len();
                this.workspace_files = files;
                this.quick_open_loading = false;
                let ws_detail = if this.branch.is_empty() {
                    format!("{count} files")
                } else {
                    format!("{} · {count} files", this.branch)
                };
                this.bootstrap
                    .complete_stage(crate::bootstrap::BootStage::Workspace, ws_detail);
                cx.notify();
                if this.file_index_dirty {
                    this.file_index_dirty = false;
                    this.refresh_file_index(cx);
                }
            });
        })
        .detach();
    }
}
