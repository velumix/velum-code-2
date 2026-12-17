//! Command Palette (`Ctrl+Shift+P`) item ranking, execution, and overlay UI.
use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{h_flex, input::Textarea, v_flex};

use crate::backend::Provider;
use crate::hud::{HudChamfer as _, HudMaterial};
use crate::motion;
use crate::ui::UiStyled as _;
use crate::{palette as c, SymbolMode, ViewKind, Workspace, CONTENT_WIDTH, MONO};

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
    OpenGpuPlayground,
    ToggleSplitEditor,
    ToggleSoftWrap,
    SendSelectionToAgent,
    OpenInlineEdit,
    FormatDocument,
    RenameSymbol,
    QuickFix,
    FindReferences,
    TriggerSignatureHelp,
    OpenProblems,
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
    ReopenClosedTab,
    CloseOtherTabs,
    CloseSavedTabs,
    CopyActivePath,
    BlameActiveLine,
    OpenFolder,
    SwitchRecentWorkspace,
    ToggleAgentDock,
    NewThread,
    Show(ViewKind),
    OpenSettingsCategory(crate::SettingsCategory),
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
    NewColabNotebook,
    OpenColabWeb,
    OpenForgeExtension,
    ReplayOpeningAnimation,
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
        let mut scored: Vec<(i32, usize, String, String, PaletteItem)> = Vec::new();
        let mut order = 0usize;
        let mut push = |label: String, hint: &str, item: PaletteItem| {
            let idx = order;
            order += 1;
            if query.is_empty() {
                scored.push((0, idx, label, hint.into(), item));
            } else if let Some(score) = palette_item_score(&label, hint, &query) {
                scored.push((score, idx, label, hint.into(), item));
            }
        };
        let in_editor = self.view == ViewKind::Editor;
        let can_save = matches!(self.view, ViewKind::Editor | ViewKind::Notebook);
        push(
            "Quick Open File… (Ctrl+P)".into(),
            "Editor",
            PaletteItem::QuickOpen,
        );
        if in_editor {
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
        }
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
            "Toggle Split Preview — Web / Image / Markdown / GPU (Ctrl+Shift+V)".into(),
            "Preview",
            PaletteItem::TogglePreview,
        );
        push(
            "Open Native WebGPU Viewport — WGSL Shader / 3D Model / Compute".into(),
            "WebGPU",
            PaletteItem::OpenGpuPlayground,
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
        if in_editor {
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
                "Find All References via LSP (Shift+F12)".into(),
                "LSP",
                PaletteItem::FindReferences,
            );
            push(
                "Trigger Signature Help via LSP (Ctrl+Shift+Space)".into(),
                "LSP",
                PaletteItem::TriggerSignatureHelp,
            );
        }
        push(
            "Open Problems Panel (Ctrl+Shift+M)".into(),
            "LSP",
            PaletteItem::OpenProblems,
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
            "Open Dashboard".into(),
            "View",
            PaletteItem::Show(ViewKind::Dashboard),
        );
        push(
            "Open Velum Beads".into(),
            "View",
            PaletteItem::Show(ViewKind::Beads),
        );
        push(
            "Open Code Editor".into(),
            "View",
            PaletteItem::Show(ViewKind::Editor),
        );
        push(
            "Connect Phone / Tailscale QR".into(),
            "Remote",
            PaletteItem::OpenSettingsCategory(crate::SettingsCategory::RemoteAccess),
        );
        push(
            "Gateways & Webhooks".into(),
            "Settings",
            PaletteItem::OpenSettingsCategory(crate::SettingsCategory::Gateways),
        );
        if can_save {
            push(
                "Save Active File (Ctrl+S)".into(),
                "Editor",
                PaletteItem::SaveFile,
            );
        }
        push(
            "Reopen Closed Tab (Ctrl+Shift+T)".into(),
            "Editor",
            PaletteItem::ReopenClosedTab,
        );
        if in_editor {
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
        }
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
        push(
            "New chat (Ctrl+N)".into(),
            "Command",
            PaletteItem::NewThread,
        );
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
            "Open Team Room (bot group chat & activity)".into(),
            "Command",
            PaletteItem::Show(ViewKind::Team),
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
            "Focus Chat view".into(),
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
            PaletteItem::OpenSettingsCategory(crate::SettingsCategory::Toolchains),
        );
        if in_editor {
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
        }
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
        if let Some(label) = self.update_state.action_label() {
            push(
                format!("Update: {label}"),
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
            "Google Colab: Open Colab Hub".into(),
            "Colab",
            PaletteItem::Show(ViewKind::Colab),
        );
        push(
            "Velum Forge: Open 3D Studio (Extension)".into(),
            "Forge",
            PaletteItem::OpenForgeExtension,
        );
        push(
            "Gojo: Open Live Roblox Studio Dashboard".into(),
            "Gojo",
            PaletteItem::Show(ViewKind::Gojo),
        );
        push(
            "GitHub: Open GitHub Hub (PRs & Issues)".into(),
            "GitHub",
            PaletteItem::Show(ViewKind::GitHub),
        );
        push(
            "Email: Open Email Inbox".into(),
            "Email",
            PaletteItem::Show(ViewKind::Email),
        );
        push(
            "Automations: Open Scheduled Agent Jobs".into(),
            "Automations",
            PaletteItem::Show(ViewKind::Automations),
        );
        push(
            "Google Colab: New Colab Notebook (.ipynb)".into(),
            "Colab",
            PaletteItem::NewColabNotebook,
        );
        push(
            "Google Colab: Open Colab Web in Split Preview".into(),
            "Colab",
            PaletteItem::OpenColabWeb,
        );
        push(
            "Select Notebook Kernel (Google Colab / Jupyter)…".into(),
            "Notebook",
            PaletteItem::SelectKernel,
        );
        push(
            "Replay Opening Animation & Bootstrap Screen".into(),
            "App",
            PaletteItem::ReplayOpeningAnimation,
        );
        for cmd in self.ext_commands.iter().take(24) {
            push(
                format!("Extension: {cmd}"),
                "VS Code Ext",
                PaletteItem::ExtCommand(cmd.clone()),
            );
        }
        if !query.is_empty() {
            scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        }
        scored
            .into_iter()
            .map(|(_, _, label, hint, item)| (label, hint, item))
            .collect()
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
            PaletteItem::GoToLine => {
                if self.view == ViewKind::Editor {
                    self.open_goto_line(window, cx);
                }
            }
            PaletteItem::GoToDocumentSymbol => {
                if self.view == ViewKind::Editor {
                    self.open_symbol_picker(SymbolMode::Document, window, cx);
                }
            }
            PaletteItem::GoToWorkspaceSymbol => {
                self.open_symbol_picker(SymbolMode::Workspace, window, cx)
            }
            PaletteItem::WorkspaceSearch => self.open_workspace_search(window, cx),
            PaletteItem::WorkspaceReplace => self.open_workspace_replace(window, cx),
            PaletteItem::SyncDiskChanges => self.sync_disk_changes(Some(window), cx),
            PaletteItem::GojoSync(action) => self.run_gojo_action(action, cx),
            PaletteItem::TogglePreview => self.toggle_preview(window, cx),
            PaletteItem::OpenGpuPlayground => self.open_gpu_playground(cx),
            PaletteItem::ToggleSplitEditor => self.toggle_split_editor(window, cx),
            PaletteItem::ToggleSoftWrap => self.toggle_soft_wrap(window, cx),
            PaletteItem::SendSelectionToAgent => {
                if self.view == ViewKind::Editor {
                    self.send_selection_to_agent(window, cx);
                }
            }
            PaletteItem::OpenInlineEdit => {
                if self.view == ViewKind::Editor {
                    self.open_inline_edit(window, cx);
                }
            }
            PaletteItem::FormatDocument => {
                if self.view == ViewKind::Editor {
                    self.format_active_file(window, cx);
                }
            }
            PaletteItem::RenameSymbol => {
                if self.view == ViewKind::Editor {
                    self.rename_symbol(window, cx);
                }
            }
            PaletteItem::QuickFix => {
                if self.view == ViewKind::Editor {
                    self.open_quick_fix(window, cx);
                }
            }
            PaletteItem::FindReferences => {
                if self.view == ViewKind::Editor {
                    self.open_references(window, cx);
                }
            }
            PaletteItem::TriggerSignatureHelp => {
                if self.view == ViewKind::Editor {
                    self.active_editor()
                        .update(cx, |e, cx| e.trigger_signature_help(cx));
                }
            }
            PaletteItem::OpenProblems => self.toggle_problems_panel(window, cx),
            PaletteItem::ToggleLineComment => {
                if self.view == ViewKind::Editor {
                    self.active_editor()
                        .update(cx, |e, cx| e.toggle_line_comment(window, cx));
                }
            }
            PaletteItem::MoveLineUp => {
                if self.view == ViewKind::Editor {
                    self.active_editor()
                        .update(cx, |e, cx| e.move_lines_active(true, window, cx));
                }
            }
            PaletteItem::MoveLineDown => {
                if self.view == ViewKind::Editor {
                    self.active_editor()
                        .update(cx, |e, cx| e.move_lines_active(false, window, cx));
                }
            }
            PaletteItem::DeleteLine => {
                if self.view == ViewKind::Editor {
                    self.active_editor()
                        .update(cx, |e, cx| e.delete_lines_active(window, cx));
                }
            }
            PaletteItem::DuplicateLine => {
                if self.view == ViewKind::Editor {
                    self.active_editor()
                        .update(cx, |e, cx| e.duplicate_lines_active(window, cx));
                }
            }
            PaletteItem::SelectNextOccurrence => {
                if self.view == ViewKind::Editor {
                    self.active_editor()
                        .update(cx, |e, cx| e.select_next_occurrence(window, cx));
                }
            }
            PaletteItem::NextHunk => {
                if self.view == ViewKind::Editor {
                    self.active_editor()
                        .update(cx, |e, cx| e.jump_hunk(true, window, cx));
                }
            }
            PaletteItem::PrevHunk => {
                if self.view == ViewKind::Editor {
                    self.active_editor()
                        .update(cx, |e, cx| e.jump_hunk(false, window, cx));
                }
            }
            PaletteItem::RevertHunk => {
                if self.view == ViewKind::Editor {
                    self.active_editor()
                        .update(cx, |e, cx| e.revert_active_hunk(window, cx));
                }
            }
            PaletteItem::RestoreLastCheckpoint => self.restore_last_checkpoint(Some(window), cx),
            PaletteItem::SaveFile => self.save_active_file(window, cx),
            PaletteItem::ReopenClosedTab => self.reopen_closed_tab(window, cx),
            PaletteItem::CloseOtherTabs => {
                if self.view == ViewKind::Editor {
                    self.active_editor()
                        .update(cx, |e, cx| e.close_other_tabs(window, cx));
                }
            }
            PaletteItem::CloseSavedTabs => {
                if self.view == ViewKind::Editor {
                    self.active_editor()
                        .update(cx, |e, cx| e.close_saved_tabs(window, cx));
                }
            }
            PaletteItem::CopyActivePath => {
                if self.view == ViewKind::Editor {
                    self.active_editor()
                        .update(cx, |e, cx| e.copy_active_relative_path(cx));
                }
            }
            PaletteItem::BlameActiveLine => {
                if self.view == ViewKind::Editor {
                    self.active_editor()
                        .update(cx, |e, cx| e.blame_active_line(cx));
                }
            }
            PaletteItem::OpenFolder => self.choose_workspace_folder(cx),
            PaletteItem::SwitchRecentWorkspace => self.toggle_workspace_menu(window, cx),
            PaletteItem::ToggleAgentDock => self.toggle_agent_dock(cx),
            PaletteItem::NewThread => self.start_new_chat(window, cx),
            PaletteItem::Show(kind) => self.show_view(kind, cx),
            PaletteItem::OpenSettingsCategory(cat) => {
                self.settings_category = cat;
                self.show_view(ViewKind::Settings, cx);
                if cat == crate::SettingsCategory::RemoteAccess {
                    self.refresh_remote_status(cx);
                } else if cat == crate::SettingsCategory::Gateways {
                    self.sync_remote_snapshot(cx);
                }
            }
            PaletteItem::SwitchBranch => self.toggle_branch_menu(window, cx),
            PaletteItem::ToggleSidebar => self.toggle_sidebar(cx),
            PaletteItem::Stop => self.stop(cx),
            PaletteItem::CloseThread => self.close_thread(cx),
            PaletteItem::AddContext => self.add_context(cx),
            PaletteItem::OpenTerminal => self.open_terminal(window, cx),
            PaletteItem::NewTerminalTab => self.new_terminal_tab(window, cx),
            PaletteItem::InstallDetectedToolchains => self.install_all_detected_toolchains(cx),
            PaletteItem::CheckForUpdates => self.check_for_updates(true, cx),
            PaletteItem::InstallUpdate => self.open_update(cx),
            PaletteItem::Theme(theme) => self.set_theme(theme, cx),
            PaletteItem::Thread(ix) => {
                self.select(ix, cx);
                self.reveal_agent_dock();
                cx.notify();
            }
            PaletteItem::History(tab) => {
                self.resume(tab, cx);
                self.reveal_agent_dock();
                cx.notify();
            }
            PaletteItem::Provider(provider) => self.choose_provider(provider, cx),
            PaletteItem::SelectKernel => self.open_kernel_picker(window, cx),
            PaletteItem::NewColabNotebook => self.create_new_colab_notebook(window, cx),
            PaletteItem::OpenColabWeb => self.open_colab_in_split_preview(window, cx),
            PaletteItem::OpenForgeExtension => self.open_forge_extension(cx),
            PaletteItem::ReplayOpeningAnimation => self.replay_opening_animation(cx),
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
                let (title, shortcut) = split_shortcut_label(&label);
                h_flex()
                    .id(("palette-row", ix))
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .chamfer_badge()
                    .cursor_pointer()
                    .when(ix == selected, |d| {
                        d.bg(HudMaterial::badge(c::element_selected(), c::accent(), 0.55))
                    })
                    .when(ix != selected, |d| d.hover(|s| s.bg(c::element_hover())))
                    .child(div().flex_1().truncate().text_label().child(title))
                    .when_some(shortcut, |d, keys| {
                        d.child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .radius_control()
                                .bg(c::element())
                                .font_family(MONO)
                                .text_meta()
                                .text_color(c::text_muted())
                                .child(keys),
                        )
                    })
                    .child(div().text_meta().text_color(c::text_subtle()).child(hint))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.palette_run(item.clone(), window, cx);
                    }))
                    .into_any_element()
            })
            .collect();
        motion::backdrop_fade(
            "palette-scrim",
            div()
                .absolute()
                .inset_0()
                .pt(px(46.))
                .px_6()
                .flex()
                .items_start()
                .justify_center()
                .bg(c::overlay())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_all_overlays(window, cx)),
                )
                .child(motion::sheet_enter(
                    "palette-sheet",
                    v_flex()
                        .w_full()
                        .max_w(px(CONTENT_WIDTH))
                        .chamfer_modal()
                        .border_1()
                        .border_color(c::accent().opacity(0.75))
                        .bg(HudMaterial::modal(c::elevated(), c::accent(), 0.88, 0.85))
                        .shadow_lg()
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .p_1p5()
                        .gap_1()
                        .child(
                            div()
                                .radius_control()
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
                                    .text_meta()
                                    .text_color(c::text_muted())
                                    .child("Nothing matches."),
                            )
                        })
                        .child(
                            v_flex()
                                .id("palette-scroll")
                                .max_h(px(360.))
                                .overflow_y_scroll()
                                .track_scroll(&self.modal_scroll)
                                .gap_0p5()
                                .children(rows),
                        )
                        .when(total > 40, |d| {
                            d.child(
                                div()
                                    .px_2()
                                    .py_1()
                                    .text_meta()
                                    .text_color(c::text_subtle())
                                    .child(format!("…and {} more — keep typing", total - 40)),
                            )
                        }),
                )),
        )
        .into_any_element()
    }
}

/// Scores a palette row against both its command `label` and category `hint`,
/// preferring label matches on ties while letting strong category matches beat
/// weak scattered label subsequences.
fn palette_item_score(label: &str, hint: &str, query: &str) -> Option<i32> {
    let label_score = palette_fuzzy_score(label, query);
    let hint_score = palette_fuzzy_score(hint, query).map(|s| s - 25);
    match (label_score, hint_score) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

/// Scores `candidate` against lowercase `query` with prefix, word-boundary, and
/// consecutive-match bonuses (matching VS Code / Zed command palette feel).
fn palette_fuzzy_score(candidate: &str, query: &str) -> Option<i32> {
    if query.is_empty() {
        return Some(0);
    }
    let hay = candidate.to_ascii_lowercase();
    if let Some(pos) = hay.find(query) {
        let boundary = pos == 0 || !hay.as_bytes()[pos - 1].is_ascii_alphanumeric();
        let bonus = if pos == 0 {
            60
        } else if boundary {
            30
        } else {
            0
        };
        return Some(200 + bonus - pos as i32);
    }
    let mut score = 0i32;
    let mut prev_end: Option<usize> = None;
    let mut search_from = 0usize;
    let hay_bytes = hay.as_bytes();
    for qch in query.chars() {
        let rel = hay[search_from..].find(qch)?;
        let pos = search_from + rel;
        let is_boundary = pos == 0 || !hay_bytes[pos - 1].is_ascii_alphanumeric();
        score += 10;
        if is_boundary {
            score += 18;
        }
        if prev_end == Some(pos) {
            score += 12;
        }
        let next = pos + qch.len_utf8();
        prev_end = Some(next);
        search_from = next;
    }
    Some(score - (hay.len() as i32 / 8))
}

/// Splits a trailing shortcut suffix like `"Quick Open File… (Ctrl+P)"` into
/// `("Quick Open File…", Some("Ctrl+P"))`.
fn split_shortcut_label(label: &str) -> (String, Option<String>) {
    if let Some(open) = label.rfind(" (") {
        if let Some(inner) = label[open + 2..].strip_suffix(')') {
            let looks_like_key = inner.contains("Ctrl")
                || inner.contains("Alt")
                || inner.contains("Shift")
                || inner == "F2";
            if looks_like_key {
                return (label[..open].to_owned(), Some(inner.to_owned()));
            }
        }
    }
    (label.to_owned(), None)
}
