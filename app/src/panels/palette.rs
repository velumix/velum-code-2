//! Command Palette (`Ctrl+Shift+P`) item ranking, execution, and overlay UI.
use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{h_flex, input::Textarea, v_flex};

use crate::backend::Provider;
use crate::{palette as c, SymbolMode, ViewKind, Workspace, CONTENT_WIDTH};

/// One runnable command-palette row.
#[derive(Clone)]
enum PaletteItem {
    QuickOpen,
    GoToLine,
    GoToDocumentSymbol,
    GoToWorkspaceSymbol,
    WorkspaceSearch,
    WorkspaceReplace,
    SyncDiskChanges,
    GojoSync(crate::toolchains::GojoAction),
    TogglePreview,
    ToggleSplitEditor,
    ToggleSoftWrap,
    SendSelectionToAgent,
    OpenInlineEdit,
    FormatDocument,
    RenameSymbol,
    QuickFix,
    ToggleLineComment,
    MoveLineUp,
    MoveLineDown,
    DeleteLine,
    DuplicateLine,
    SelectNextOccurrence,
    NextHunk,
    PrevHunk,
    RevertHunk,
    RestoreLastCheckpoint,
    SaveFile,
    CloseOtherTabs,
    CloseSavedTabs,
    CopyActivePath,
    BlameActiveLine,
    OpenFolder,
    SwitchRecentWorkspace,
    ToggleAgentDock,
    NewThread,
    Show(ViewKind),
    SwitchBranch,
    ToggleSidebar,
    Stop,
    CloseThread,
    AddContext,
    OpenTerminal,
    NewTerminalTab,
    InstallDetectedToolchains,
    CheckForUpdates,
    InstallUpdate,
    Theme(c::AppTheme),
    Thread(usize),
    History(String),
    Provider(Provider),
    SelectKernel,
    ExtCommand(String),
}

impl Workspace {
    /// Palette rows matching the query, best categories first.
    fn palette_items(&self, cx: &App) -> Vec<(String, String, PaletteItem)> {
        let query = self
            .palette_query
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
        let mut items: Vec<(String, String, PaletteItem)> = Vec::new();
        let mut push = |label: String, hint: &str, item: PaletteItem| {
            if query.is_empty() || label.to_ascii_lowercase().contains(&query) {
                items.push((label, hint.into(), item));
            }
        };
        push(
            "Quick Open File… (Ctrl+P)".into(),
            "Editor",
            PaletteItem::QuickOpen,
        );
        push(
            "Go to Line:Column… (Ctrl+G)".into(),
            "Editor",
            PaletteItem::GoToLine,
        );
        push(
            "Go to Symbol in File… (Ctrl+Shift+O)".into(),
            "Symbols",
            PaletteItem::GoToDocumentSymbol,
        );
        push(
            "Go to Symbol in Workspace… (Ctrl+T)".into(),
            "Symbols",
            PaletteItem::GoToWorkspaceSymbol,
        );
        push(
            "Search in Workspace (Ctrl+Shift+F)".into(),
            "Search",
            PaletteItem::WorkspaceSearch,
        );
        push(
            "Search and Replace in Workspace (Ctrl+Shift+H)".into(),
            "Search",
            PaletteItem::WorkspaceReplace,
        );
        push(
            "Reload Unmodified Tabs & Refresh Explorer from Disk".into(),
            "Workspace",
            PaletteItem::SyncDiskChanges,
        );
        if self.has_gojo_support() {
            push(
                "Gojo: Pull Roblox Scripts from Studio (gojo --pull)".into(),
                "Gojo",
                PaletteItem::GojoSync(crate::toolchains::GojoAction::Pull),
            );
            push(
                "Gojo: Push Local Scripts to Studio (gojo --push)".into(),
                "Gojo",
                PaletteItem::GojoSync(crate::toolchains::GojoAction::Push),
            );
            push(
                "Gojo: Dry-Run Push to Studio (gojo --push --dry-run)".into(),
                "Gojo",
                PaletteItem::GojoSync(crate::toolchains::GojoAction::PushDryRun),
            );
        }
        push(
            "Toggle Split Preview — Web / Image / Markdown (Ctrl+Shift+V)".into(),
            "Preview",
            PaletteItem::TogglePreview,
        );
        push(
            "Toggle Split Editor Pane (Ctrl+\\)".into(),
            "Editor",
            PaletteItem::ToggleSplitEditor,
        );
        push(
            "Toggle Soft Wrap (Alt+Z)".into(),
            "Editor",
            PaletteItem::ToggleSoftWrap,
        );
        push(
            "Add Selection / Active File to Agent (Ctrl+L)".into(),
            "Agent",
            PaletteItem::SendSelectionToAgent,
        );
        push(
            "Inline AI Edit on Selection / File (Ctrl+K)".into(),
            "Agent",
            PaletteItem::OpenInlineEdit,
        );
        push(
            "Format Document via LSP (Shift+Alt+F)".into(),
            "LSP",
            PaletteItem::FormatDocument,
        );
        push(
            "Rename Symbol via LSP (F2)".into(),
            "LSP",
            PaletteItem::RenameSymbol,
        );
        push(
            "Open Git Diff & Commit History (Ctrl+Shift+G)".into(),
            "Git",
            PaletteItem::Show(ViewKind::Diff),
        );
        push(
            "Switch / Create Git Branch…".into(),
            "Git",
            PaletteItem::SwitchBranch,
        );
        push(
            "Open Code Editor".into(),
            "View",
            PaletteItem::Show(ViewKind::Editor),
        );
        push(
            "Save Active File (Ctrl+S)".into(),
            "Editor",
            PaletteItem::SaveFile,
        );
        push(
            "Close Other Saved Tabs".into(),
            "Editor",
            PaletteItem::CloseOtherTabs,
        );
        push(
            "Close All Saved Tabs".into(),
            "Editor",
            PaletteItem::CloseSavedTabs,
        );
        push(
            "Copy Active File Relative Path".into(),
            "Editor",
            PaletteItem::CopyActivePath,
        );
        push(
            "Git Blame Current Line".into(),
            "Git",
            PaletteItem::BlameActiveLine,
        );
        push(
            "Open Project Folder…".into(),
            "Workspace",
            PaletteItem::OpenFolder,
        );
        push(
            "Switch Recent Workspace… (Ctrl+Alt+O)".into(),
            "Workspace",
            PaletteItem::SwitchRecentWorkspace,
        );
        push(
            "Toggle Agent Panel (Ctrl+Shift+A)".into(),
            "View",
            PaletteItem::ToggleAgentDock,
        );
        push("New thread".into(), "Command", PaletteItem::NewThread);
        push(
            "Open Kanban board".into(),
            "Command",
            PaletteItem::Show(ViewKind::Kanban),
        );
        push(
            "Open Bots".into(),
            "Command",
            PaletteItem::Show(ViewKind::Bots),
        );
        push(
            "Open Memory".into(),
            "Command",
            PaletteItem::Show(ViewKind::Memory),
        );
        push(
            "Open Extensions & Plugins (Ctrl+Shift+X)".into(),
            "Command",
            PaletteItem::Show(ViewKind::Extensions),
        );
        push(
            "Open Settings (Ctrl+,)".into(),
            "Command",
            PaletteItem::Show(ViewKind::Settings),
        );
        push(
            "Back to conversation".into(),
            "Command",
            PaletteItem::Show(ViewKind::Chat),
        );
        push(
            "Toggle sidebar".into(),
            "Command",
            PaletteItem::ToggleSidebar,
        );
        push(
            "Add context files…".into(),
            "Command",
            PaletteItem::AddContext,
        );
        push(
            "Open terminal here".into(),
            "Command",
            PaletteItem::OpenTerminal,
        );
        push(
            "New terminal tab (Ctrl+Shift+`)".into(),
            "Terminal",
            PaletteItem::NewTerminalTab,
        );
        push(
            "Install Missing Workspace Language Servers (LSPs)".into(),
            "Toolchains",
            PaletteItem::InstallDetectedToolchains,
        );
        push(
            "Manage Languages & LSP Toolchains".into(),
            "Toolchains",
            PaletteItem::Show(ViewKind::Settings),
        );
        push(
            "Quick Fix / LSP Code Actions (Ctrl+.)".into(),
            "Editor",
            PaletteItem::QuickFix,
        );
        push(
            "Toggle Line Comment (Ctrl+/)".into(),
            "Editor",
            PaletteItem::ToggleLineComment,
        );
        push(
            "Move Line Up (Alt+Up)".into(),
            "Editor",
            PaletteItem::MoveLineUp,
        );
        push(
            "Move Line Down (Alt+Down)".into(),
            "Editor",
            PaletteItem::MoveLineDown,
        );
        push(
            "Duplicate Line Down (Shift+Alt+Down)".into(),
            "Editor",
            PaletteItem::DuplicateLine,
        );
        push(
            "Delete Line (Ctrl+Shift+K)".into(),
            "Editor",
            PaletteItem::DeleteLine,
        );
        push(
            "Select Next Occurrence (Ctrl+D)".into(),
            "Editor",
            PaletteItem::SelectNextOccurrence,
        );
        push(
            "Next Git Hunk (Alt+F5)".into(),
            "Git",
            PaletteItem::NextHunk,
        );
        push(
            "Previous Git Hunk (Shift+Alt+F5)".into(),
            "Git",
            PaletteItem::PrevHunk,
        );
        push(
            "Revert Current Git Hunk".into(),
            "Git",
            PaletteItem::RevertHunk,
        );
        if self.checkpoints.latest().is_some() {
            push(
                "Restore Last Agent Checkpoint".into(),
                "Agent",
                PaletteItem::RestoreLastCheckpoint,
            );
        }
        push(
            "Check for Updates (GitHub Releases)".into(),
            "Updates",
            PaletteItem::CheckForUpdates,
        );
        if let crate::updater::UpdateState::Available(info) = &self.update_state {
            push(
                format!("Install Update v{} & Restart", info.version),
                "Updates",
                PaletteItem::InstallUpdate,
            );
        }
        for &theme in c::AppTheme::ALL {
            push(
                format!("Theme: {}", theme.label()),
                "Theme",
                PaletteItem::Theme(theme),
            );
        }
        push("Stop current turn".into(), "Command", PaletteItem::Stop);
        push(
            "Close current thread".into(),
            "Command",
            PaletteItem::CloseThread,
        );
        for provider in Provider::ALL {
            push(
                format!("New thread on {}", provider.label()),
                "Provider",
                PaletteItem::Provider(provider),
            );
        }
        for (ix, thread) in self.threads.iter().enumerate() {
            push(thread.title.to_string(), "Thread", PaletteItem::Thread(ix));
        }
        let open: std::collections::HashSet<&str> = self
            .threads
            .iter()
            .filter_map(|t| t.tab.as_deref())
            .collect();
        for saved in self
            .history
            .iter()
            .filter(|saved| !open.contains(saved.tab.as_str()))
            .take(20)
        {
            push(
                saved.title.clone(),
                "History",
                PaletteItem::History(saved.tab.clone()),
            );
        }
        push(
            "Select Notebook Kernel (Google Colab / Jupyter)…".into(),
            "Notebook",
            PaletteItem::SelectKernel,
        );
        for cmd in self.ext_commands.iter().take(24) {
            push(
                format!("Extension: {cmd}"),
                "VS Code Ext",
                PaletteItem::ExtCommand(cmd.clone()),
            );
        }
        items
    }

    /// Runs the selected palette row (Enter in the palette input).
    pub(crate) fn palette_run_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut items = self.palette_items(cx);
        if items.is_empty() {
            return;
        }
        let max_visible = items.len().min(40);
        let ix = self.modal_selected_index.min(max_visible - 1);
        let (_, _, item) = items.remove(ix);
        self.palette_run(item, window, cx);
    }

    pub(crate) fn palette_visible_count(&self, cx: &App) -> usize {
        self.palette_items(cx).len().min(40)
    }

    fn palette_run(&mut self, item: PaletteItem, window: &mut Window, cx: &mut Context<Self>) {
        self.palette_open = false;
        self.modal_selected_index = 0;
        self.palette_query
            .update(cx, |state, cx| state.set_value("", window, cx));
        match item {
            PaletteItem::QuickOpen => self.open_quick_file(window, cx),
            PaletteItem::GoToLine => self.open_goto_line(window, cx),
            PaletteItem::GoToDocumentSymbol => {
                self.open_symbol_picker(SymbolMode::Document, window, cx)
            }
            PaletteItem::GoToWorkspaceSymbol => {
                self.open_symbol_picker(SymbolMode::Workspace, window, cx)
            }
            PaletteItem::WorkspaceSearch => self.open_workspace_search(window, cx),
            PaletteItem::WorkspaceReplace => self.open_workspace_replace(window, cx),
            PaletteItem::SyncDiskChanges => self.sync_disk_changes(Some(window), cx),
            PaletteItem::GojoSync(action) => self.run_gojo_action(action, cx),
            PaletteItem::TogglePreview => self.toggle_preview(window, cx),
            PaletteItem::ToggleSplitEditor => self.toggle_split_editor(window, cx),
            PaletteItem::ToggleSoftWrap => self.toggle_soft_wrap(window, cx),
            PaletteItem::SendSelectionToAgent => self.send_selection_to_agent(window, cx),
            PaletteItem::OpenInlineEdit => self.open_inline_edit(window, cx),
            PaletteItem::FormatDocument => self.format_active_file(window, cx),
            PaletteItem::RenameSymbol => self.rename_symbol(window, cx),
            PaletteItem::QuickFix => self.open_quick_fix(window, cx),
            PaletteItem::ToggleLineComment => self
                .active_editor()
                .update(cx, |e, cx| e.toggle_line_comment(window, cx)),
            PaletteItem::MoveLineUp => self
                .active_editor()
                .update(cx, |e, cx| e.move_lines_active(true, window, cx)),
            PaletteItem::MoveLineDown => self
                .active_editor()
                .update(cx, |e, cx| e.move_lines_active(false, window, cx)),
            PaletteItem::DeleteLine => self
                .active_editor()
                .update(cx, |e, cx| e.delete_lines_active(window, cx)),
            PaletteItem::DuplicateLine => self
                .active_editor()
                .update(cx, |e, cx| e.duplicate_lines_active(window, cx)),
            PaletteItem::SelectNextOccurrence => self
                .active_editor()
                .update(cx, |e, cx| e.select_next_occurrence(window, cx)),
            PaletteItem::NextHunk => self
                .active_editor()
                .update(cx, |e, cx| e.jump_hunk(true, window, cx)),
            PaletteItem::PrevHunk => self
                .active_editor()
                .update(cx, |e, cx| e.jump_hunk(false, window, cx)),
            PaletteItem::RevertHunk => self
                .active_editor()
                .update(cx, |e, cx| e.revert_active_hunk(window, cx)),
            PaletteItem::RestoreLastCheckpoint => self.restore_last_checkpoint(Some(window), cx),
            PaletteItem::SaveFile => self.save_active_file(window, cx),
            PaletteItem::CloseOtherTabs => self
                .active_editor()
                .update(cx, |e, cx| e.close_other_tabs(window, cx)),
            PaletteItem::CloseSavedTabs => self
                .active_editor()
                .update(cx, |e, cx| e.close_saved_tabs(window, cx)),
            PaletteItem::CopyActivePath => self
                .active_editor()
                .update(cx, |e, cx| e.copy_active_relative_path(cx)),
            PaletteItem::BlameActiveLine => self
                .active_editor()
                .update(cx, |e, cx| e.blame_active_line(cx)),
            PaletteItem::OpenFolder => self.choose_workspace_folder(cx),
            PaletteItem::SwitchRecentWorkspace => self.toggle_workspace_menu(cx),
            PaletteItem::ToggleAgentDock => self.toggle_agent_dock(cx),
            PaletteItem::NewThread => self.new_thread(cx),
            PaletteItem::Show(kind) => self.show_view(kind, cx),
            PaletteItem::SwitchBranch => self.toggle_branch_menu(window, cx),
            PaletteItem::ToggleSidebar => {
                self.sidebar_open = !self.sidebar_open;
                self.save_shell_preferences();
                cx.notify();
            }
            PaletteItem::Stop => self.stop(cx),
            PaletteItem::CloseThread => self.close_thread(cx),
            PaletteItem::AddContext => self.add_context(cx),
            PaletteItem::OpenTerminal => self.open_terminal(window, cx),
            PaletteItem::NewTerminalTab => self.new_terminal_tab(window, cx),
            PaletteItem::InstallDetectedToolchains => self.install_all_detected_toolchains(cx),
            PaletteItem::CheckForUpdates => self.check_for_updates(true, cx),
            PaletteItem::InstallUpdate => self.install_available_update(cx),
            PaletteItem::Theme(theme) => self.set_theme(theme, cx),
            PaletteItem::Thread(ix) => self.select(ix, cx),
            PaletteItem::History(tab) => self.resume(tab, cx),
            PaletteItem::Provider(provider) => self.choose_provider(provider, cx),
            PaletteItem::SelectKernel => self.open_kernel_picker(window, cx),
            PaletteItem::ExtCommand(cmd) => self.ext_host.execute_command(cmd),
        }
    }

    /// Command palette overlay, shown above the composer while open.
    pub(crate) fn palette_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.palette_open {
            return div().into_any_element();
        }
        let items = self.palette_items(cx);
        let total = items.len();
        let visible_len = total.min(40);
        let selected = if visible_len == 0 {
            0
        } else {
            self.modal_selected_index.min(visible_len - 1)
        };
        let rows: Vec<AnyElement> = items
            .into_iter()
            .take(40)
            .enumerate()
            .map(|(ix, (label, hint, item))| {
                h_flex()
                    .id(("palette-row", ix))
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .rounded_md()
                    .cursor_pointer()
                    .when(ix == selected, |d| d.bg(c::element_selected()))
                    .when(ix != selected, |d| d.hover(|s| s.bg(c::element_hover())))
                    .child(div().flex_1().truncate().text_sm().child(label))
                    .child(
                        div()
                            .text_xs()
                            .text_color(c::text_placeholder())
                            .child(hint),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.palette_run(item.clone(), window, cx);
                    }))
                    .into_any_element()
            })
            .collect();
        div()
            .absolute()
            .inset_0()
            .pt(px(46.))
            .px_6()
            .flex()
            .items_start()
            .justify_center()
            .bg(Hsla::from(rgb(0x000000)).opacity(0.28))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.close_all_overlays(window, cx)),
            )
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .rounded_lg()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::surface())
                    .shadow_lg()
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .p_1p5()
                    .gap_1()
                    .child(
                        div()
                            .rounded_md()
                            .border_1()
                            .border_color(c::border_strong())
                            .bg(c::bg())
                            .px_1p5()
                            .child(
                                Textarea::new(&self.palette_query)
                                    .appearance(false)
                                    .bordered(false),
                            ),
                    )
                    .when(rows.is_empty(), |d| {
                        d.child(
                            div()
                                .px_2()
                                .py_2()
                                .text_xs()
                                .text_color(c::text_muted())
                                .child("Nothing matches."),
                        )
                    })
                    .child(
                        v_flex()
                            .id("palette-scroll")
                            .max_h(px(360.))
                            .overflow_y_scroll()
                            .gap_0p5()
                            .children(rows),
                    )
                    .when(total > 40, |d| {
                        d.child(
                            div()
                                .px_2()
                                .py_1()
                                .text_xs()
                                .text_color(c::text_placeholder())
                                .child(format!("…and {} more — keep typing", total - 40)),
                        )
                    }),
            )
            .into_any_element()
    }
}
