//! Sidebar panels (Kanban, Bots, Memory, Settings) and the command palette
//! and notifications overlays. Data comes from the same backend stores the
//! WebView app uses; every load and mutation runs on a worker thread.
use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::Textarea,
    text::TextView,
    v_flex, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
};
use gpui_kit_assets::IconName as KitIcon;

use crate::backend::{self, KanbanRequest, MemoryRequest, Provider};
use crate::extensions;
use crate::{
    markdown_style, palette as c, ExtensionsTab, SymbolMode, ViewKind, Workspace, CONTENT_WIDTH,
};

/// Board columns in display order, with the WebView board's labels.
const COLUMNS: [(&str, &str); 4] = [
    ("backlog", "Backlog"),
    ("progress", "In Progress"),
    ("review", "Review"),
    ("done", "Done"),
];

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
}

/// First `n` characters of a card/note body, for previews.
fn excerpt(text: &str, n: usize) -> String {
    let text = text.trim();
    match text.char_indices().nth(n) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text.to_owned(),
    }
}

/// Last path segment of a workspace folder.
fn folder_name(path: &str) -> String {
    path.trim_end_matches(['\\', '/'])
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or_default()
        .to_owned()
}

/// Parses a bot profile's `#rrggbb` color, falling back to the accent.
fn bot_color(color: &str) -> Hsla {
    let hex = color.trim_start_matches('#');
    u32::from_str_radix(hex, 16)
        .map(|value| rgb(value).into())
        .unwrap_or_else(|_| c::accent())
}

impl Workspace {
    pub(crate) fn load_board(&mut self, cx: &mut Context<Self>) {
        self.kanban_apply(KanbanRequest::Load {}, cx);
    }

    /// Runs a board request on a worker thread and stores the result.
    fn kanban_apply(&mut self, request: KanbanRequest, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let workspace = self.workspace_path();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::kanban(&app, &workspace, request));
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(board) => {
                        this.board = Some(board);
                        this.panel_error = None;
                    }
                    Err(error) => this.panel_error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Adds the typed title as a backlog card.
    pub(crate) fn kanban_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.card_title.read(cx).value().trim().to_string();
        if title.is_empty() {
            return;
        }
        self.card_title
            .update(cx, |state, cx| state.set_value("", window, cx));
        let Some(app) = self.app_handle() else {
            return;
        };
        let workspace = self.workspace_path();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::kanban_create(&app, &workspace, &title));
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(board) => {
                        this.board = Some(board);
                        this.panel_error = None;
                    }
                    Err(error) => this.panel_error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Moves a card one column left (`delta` -1) or right (+1).
    fn kanban_move(&mut self, card_id: String, delta: i32, cx: &mut Context<Self>) {
        let Some(board) = &self.board else {
            return;
        };
        let Some(card) = board.cards.iter().find(|card| card.id == card_id) else {
            return;
        };
        let Some(index) = COLUMNS.iter().position(|(id, _)| *id == card.column) else {
            return;
        };
        let target = index as i32 + delta;
        if !(0..COLUMNS.len() as i32).contains(&target) {
            return;
        }
        self.kanban_apply(
            KanbanRequest::Move {
                revision: board.revision,
                id: card_id,
                column: COLUMNS[target as usize].0.into(),
                before: None,
            },
            cx,
        );
    }

    /// Sends a card to the board's trash.
    fn kanban_delete(&mut self, card_id: String, cx: &mut Context<Self>) {
        let Some(board) = &self.board else {
            return;
        };
        self.kanban_apply(
            KanbanRequest::Delete {
                revision: board.revision,
                id: card_id,
            },
            cx,
        );
    }

    pub(crate) fn load_bots(&mut self, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::bots(&app));
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(view) => {
                        this.bots_view = Some(view);
                        this.panel_error = None;
                    }
                    Err(error) => this.panel_error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Starts a conversation as one of the bots.
    fn bot_chat(&mut self, bot_id: String, cx: &mut Context<Self>) {
        let Some(profile) = self
            .bots_view
            .as_ref()
            .and_then(|view| view.profiles.iter().find(|p| p.id == bot_id).cloned())
        else {
            return;
        };
        if !profile.enabled {
            self.panel_error = Some(format!(
                "{} is disabled. Enable it in the WebView Bots panel first.",
                profile.name
            ));
            cx.notify();
            return;
        }
        self.pending_bot = Some(profile);
        self.new_thread(cx);
    }

    /// Opens a bot's profile folder or memory vault in Explorer.
    fn bot_open(&mut self, bot_id: String, memory: bool, cx: &mut Context<Self>) {
        if let Some(app) = self.app_handle() {
            if let Err(error) = backend::bots_open(&app, &bot_id, memory) {
                self.panel_error = Some(error);
                cx.notify();
            }
        }
    }

    pub(crate) fn load_memory(&mut self, cx: &mut Context<Self>) {
        let query = self.memory_query.read(cx).value().trim().to_string();
        self.memory_apply(MemoryRequest::List { query }, cx);
    }

    /// Runs a memory request on a worker thread and stores the result.
    fn memory_apply(&mut self, request: MemoryRequest, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let workspace = self.workspace_path();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::memory(&app, &workspace, request));
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(view) => {
                        this.memory_view = Some(view);
                        this.panel_error = None;
                    }
                    Err(error) => this.panel_error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Saves the note drafted at the bottom of the Memory panel.
    fn memory_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.memory_title.read(cx).value().trim().to_string();
        let body = self.memory_body.read(cx).value().trim().to_string();
        if title.is_empty() {
            self.panel_error = Some("Give the new note a title first.".into());
            cx.notify();
            return;
        }
        self.memory_title
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.memory_body
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.memory_apply(
            MemoryRequest::Save {
                id: None,
                revision: None,
                title,
                body,
                tags: Vec::new(),
                scope: Default::default(),
                status: Default::default(),
                pinned: false,
            },
            cx,
        );
    }

    /// Deletes the expanded note.
    fn memory_delete(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected_note.clone() else {
            return;
        };
        let Some(note) = self
            .memory_view
            .as_ref()
            .and_then(|view| view.notes.iter().find(|note| note.meta.id == id))
        else {
            return;
        };
        let request = MemoryRequest::Delete {
            id: note.meta.id.clone(),
            revision: note.revision.clone(),
        };
        self.selected_note = None;
        self.memory_apply(request, cx);
    }

    /// Shows a view without the nav-row toggle behavior (palette actions).
    pub(crate) fn show_view(&mut self, kind: ViewKind, cx: &mut Context<Self>) {
        if self.view != kind {
            self.view = kind;
            self.panel_error = None;
            match kind {
                ViewKind::Diff => self.diff_panel.update(cx, |d, cx| d.refresh(cx)),
                ViewKind::Kanban => self.load_board(cx),
                ViewKind::Bots => self.load_bots(cx),
                ViewKind::Memory => self.load_memory(cx),
                ViewKind::Extensions => self.refresh_extensions_view(cx),
                ViewKind::Chat | ViewKind::Editor | ViewKind::Settings => {}
            }
        }
        cx.notify();
    }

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
            "Open Settings".into(),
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
        items
    }

    /// Runs the selected palette row (Enter in the palette input).
    pub(crate) fn palette_run_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut items = self.palette_items(cx);
        if items.is_empty() {
            return;
        }
        let max_visible = items.len().min(14);
        let ix = self.modal_selected_index.min(max_visible - 1);
        let (_, _, item) = items.remove(ix);
        self.palette_run(item, window, cx);
    }

    pub(crate) fn palette_visible_count(&self, cx: &App) -> usize {
        self.palette_items(cx).len().min(14)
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
        }
    }

    /// Panel chrome: header with title, folder context and a way back.
    fn panel_frame(
        &self,
        title: &'static str,
        content: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        v_flex()
            .flex_1()
            .min_h_0()
            .child(
                h_flex()
                    .h(px(34.))
                    .px_3()
                    .gap_2()
                    .flex_none()
                    .border_b_1()
                    .border_color(c::border())
                    .child(div().text_sm().font_semibold().child(title))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_xs()
                            .text_color(c::text_placeholder())
                            .child(folder_name(&self.workspace_path())),
                    )
                    .child(
                        Button::new("panel-back")
                            .ghost()
                            .xsmall()
                            .icon(KitIcon::X)
                            .label("Back to editor")
                            .on_click(
                                cx.listener(|this, _, _, cx| this.show_view(ViewKind::Editor, cx)),
                            ),
                    ),
            )
            .when_some(self.panel_error.clone(), |d, error| {
                d.child(
                    div()
                        .px_3()
                        .py_1p5()
                        .text_xs()
                        .text_color(c::red())
                        .border_b_1()
                        .border_color(c::border())
                        .child(error),
                )
            })
            .child(content)
            .into_any_element()
    }

    /// The workspace's kanban board with move/delete/add.
    pub(crate) fn kanban_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let columns: AnyElement = match &self.board {
            None => div()
                .p_4()
                .text_sm()
                .text_color(c::text_muted())
                .child("Loading board…")
                .into_any_element(),
            Some(board) => {
                let titles: std::collections::HashMap<&str, &str> = board
                    .cards
                    .iter()
                    .map(|card| (card.id.as_str(), card.title.as_str()))
                    .collect();
                let done: std::collections::HashSet<&str> = board
                    .cards
                    .iter()
                    .filter(|card| card.column == "done")
                    .map(|card| card.id.as_str())
                    .collect();
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .gap_2()
                    .px_3()
                    .pb_3()
                    .children(COLUMNS.iter().enumerate().map(|(col_ix, (column, label))| {
                        let cards: Vec<(usize, crate::backend::KanbanCard)> = board
                            .cards
                            .iter()
                            .enumerate()
                            .filter(|(_, card)| card.column == *column)
                            .map(|(pos, card)| (pos, card.clone()))
                            .collect();
                        let count = cards.len();
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .rounded_lg()
                            .border_1()
                            .border_color(c::border())
                            .bg(c::surface())
                            .child(
                                h_flex()
                                    .px_2()
                                    .py_1p5()
                                    .gap_1()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(c::text_muted())
                                    .child(div().flex_1().child(*label))
                                    .child(
                                        div()
                                            .px_1p5()
                                            .rounded_full()
                                            .bg(c::element())
                                            .child(count.to_string()),
                                    ),
                            )
                            .child(
                                v_flex()
                                    .id(("kanban-col", col_ix))
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .p_1p5()
                                    .gap_1p5()
                                    .children(cards.into_iter().map(|(pos, card)| {
                                        self.kanban_card(pos, col_ix, card, &titles, &done, cx)
                                    })),
                            )
                            .into_any_element()
                    }))
                    .into_any_element()
            }
        };
        let content = v_flex()
            .flex_1()
            .min_h_0()
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .flex_none()
                    .child(
                        div()
                            .flex_1()
                            .rounded_md()
                            .border_1()
                            .border_color(c::border_strong())
                            .bg(c::surface())
                            .px_1()
                            .child(Textarea::new(&self.card_title).appearance(false)),
                    )
                    .child(
                        Button::new("kanban-add")
                            .primary()
                            .small()
                            .icon(IconName::Plus)
                            .label("Add card")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.kanban_add(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("kanban-refresh")
                            .small()
                            .label("Refresh")
                            .on_click(cx.listener(|this, _, _, cx| this.load_board(cx))),
                    ),
            )
            .child(columns)
            .into_any_element();
        self.panel_frame("Kanban", content, cx)
    }

    /// One board card with its move and delete buttons.
    fn kanban_card(
        &self,
        pos: usize,
        col_ix: usize,
        card: crate::backend::KanbanCard,
        titles: &std::collections::HashMap<&str, &str>,
        done: &std::collections::HashSet<&str>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let blockers: Vec<String> = card
            .dependencies
            .iter()
            .filter(|id| !done.contains(id.as_str()))
            .map(|id| {
                titles
                    .get(id.as_str())
                    .unwrap_or(&"Deleted prerequisite")
                    .to_string()
            })
            .collect();
        let priority_color = match card.priority.as_str() {
            "high" => c::red(),
            "low" => c::text_placeholder(),
            _ => c::yellow(),
        };
        let id_left = card.id.clone();
        let id_right = card.id.clone();
        let id_delete = card.id.clone();
        v_flex()
            .rounded_md()
            .border_1()
            .border_color(c::border())
            .bg(c::bg())
            .p_2()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .text_color(c::text())
                    .child(card.title.clone()),
            )
            .when(!card.description.trim().is_empty(), |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(c::text_muted())
                        .child(excerpt(&card.description, 140)),
                )
            })
            .when(!blockers.is_empty(), |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(c::yellow())
                        .child(format!("Waiting on: {}", blockers.join(", "))),
                )
            })
            .child(
                h_flex()
                    .gap_1()
                    .text_xs()
                    .child(
                        div()
                            .text_color(priority_color)
                            .child(card.priority.clone()),
                    )
                    .when_some(card.due_date.clone(), |d, due| {
                        d.child(
                            div()
                                .text_color(c::text_placeholder())
                                .child(format!("due {due}")),
                        )
                    })
                    .child(div().flex_1())
                    .when(col_ix > 0, |d| {
                        d.child(
                            Button::new(("kb-left", pos))
                                .ghost()
                                .xsmall()
                                .icon(IconName::ChevronLeft)
                                .tooltip("Move left")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.kanban_move(id_left.clone(), -1, cx)
                                })),
                        )
                    })
                    .when(col_ix + 1 < COLUMNS.len(), |d| {
                        d.child(
                            Button::new(("kb-right", pos))
                                .ghost()
                                .xsmall()
                                .icon(IconName::ChevronRight)
                                .tooltip("Move right")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.kanban_move(id_right.clone(), 1, cx)
                                })),
                        )
                    })
                    .child(
                        Button::new(("kb-delete", pos))
                            .ghost()
                            .xsmall()
                            .label("Delete")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.kanban_delete(id_delete.clone(), cx)
                            })),
                    ),
            )
            .into_any_element()
    }

    /// Bot profiles with "New chat" and folder shortcuts.
    pub(crate) fn bots_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let list: AnyElement = match &self.bots_view {
            None => div()
                .p_4()
                .text_sm()
                .text_color(c::text_muted())
                .child("Loading bots…")
                .into_any_element(),
            Some(view) if view.profiles.is_empty() => div()
                .p_4()
                .text_sm()
                .text_color(c::text_muted())
                .child("No bots yet. Create one in the WebView Bots panel.")
                .into_any_element(),
            Some(view) => v_flex()
                .id("bots-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_3()
                .gap_2()
                .children(view.profiles.iter().enumerate().map(|(ix, bot)| {
                    let chat_id = bot.id.clone();
                    let files_id = bot.id.clone();
                    let vault_id = bot.id.clone();
                    let model = if bot.options.model.is_empty() {
                        "Default model".into()
                    } else {
                        bot.options.model.clone()
                    };
                    let meta = format!(
                        "{} · {} · {}",
                        bot.provider.label(),
                        model,
                        if bot.enabled { "enabled" } else { "disabled" }
                    );
                    h_flex()
                        .gap_3()
                        .p_3()
                        .rounded_lg()
                        .border_1()
                        .border_color(c::border())
                        .bg(c::surface())
                        .child(
                            div()
                                .size(px(34.))
                                .rounded_full()
                                .bg(bot_color(&bot.color))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_sm()
                                .child(bot.avatar.clone()),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .child(div().text_sm().font_semibold().child(bot.name.clone()))
                                .when(!bot.role.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .truncate()
                                            .text_xs()
                                            .text_color(c::text_muted())
                                            .child(bot.role.clone()),
                                    )
                                })
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(c::text_placeholder())
                                        .child(meta),
                                ),
                        )
                        .child(
                            Button::new(("bot-chat", ix))
                                .primary()
                                .small()
                                .label("New chat")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.bot_chat(chat_id.clone(), cx)
                                })),
                        )
                        .child(
                            Button::new(("bot-files", ix))
                                .small()
                                .label("Files")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.bot_open(files_id.clone(), false, cx)
                                })),
                        )
                        .child(
                            Button::new(("bot-vault", ix))
                                .small()
                                .label("Memory")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.bot_open(vault_id.clone(), true, cx)
                                })),
                        )
                        .into_any_element()
                }))
                .into_any_element(),
        };
        let content = v_flex()
            .flex_1()
            .min_h_0()
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .flex_none()
                    .child(div().flex_1().text_xs().text_color(c::text_muted()).child("Starting a chat runs the conversation as that bot, on its own provider and model."))
                    .child(
                        Button::new("bots-refresh")
                            .small()
                            .label("Refresh")
                            .on_click(cx.listener(|this, _, _, cx| this.load_bots(cx))),
                    ),
            )
            .child(list)
            .into_any_element();
        self.panel_frame("Bots", content, cx)
    }

    /// Vault notes for the workspace: search, expand, add, delete.
    pub(crate) fn memory_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let md_style = markdown_style(cx);
        let list: AnyElement = match &self.memory_view {
            None => div()
                .p_4()
                .text_sm()
                .text_color(c::text_muted())
                .child("Loading memory…")
                .into_any_element(),
            Some(view) if view.notes.is_empty() => div()
                .p_4()
                .text_sm()
                .text_color(c::text_muted())
                .child("No notes match. Add the first one below.")
                .into_any_element(),
            Some(view) => v_flex()
                .id("memory-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_3()
                .gap_2()
                .children(view.notes.iter().enumerate().map(|(ix, note)| {
                    let note_id = note.meta.id.clone();
                    let expanded = self.selected_note.as_deref() == Some(note.meta.id.as_str());
                    let meta = format!(
                        "{:?} · {:?}{}{}",
                        note.meta.scope,
                        note.meta.status,
                        if note.meta.pinned { " · pinned" } else { "" },
                        if note.meta.tags.is_empty() {
                            String::new()
                        } else {
                            format!(" · {}", note.meta.tags.join(", "))
                        }
                    );
                    let mut row = v_flex()
                        .id(("note", ix))
                        .rounded_lg()
                        .border_1()
                        .border_color(if expanded {
                            c::border_strong()
                        } else {
                            c::border()
                        })
                        .bg(c::surface())
                        .p_3()
                        .gap_1()
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.selected_note =
                                if this.selected_note.as_deref() == Some(note_id.as_str()) {
                                    None
                                } else {
                                    Some(note_id.clone())
                                };
                            cx.notify();
                        }))
                        .child(
                            div()
                                .text_sm()
                                .font_semibold()
                                .child(note.meta.title.clone()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(c::text_placeholder())
                                .child(meta),
                        );
                    if expanded {
                        row = row
                            .child(
                                div().text_sm().child(
                                    TextView::markdown(("note-body", ix), note.body.clone())
                                        .style(md_style.clone())
                                        .selectable(true),
                                ),
                            )
                            .child(
                                h_flex().child(div().flex_1()).child(
                                    Button::new("note-delete")
                                        .small()
                                        .label("Delete note")
                                        .on_click(
                                            cx.listener(|this, _, _, cx| this.memory_delete(cx)),
                                        ),
                                ),
                            );
                    } else if !note.body.trim().is_empty() {
                        row = row.child(
                            div()
                                .text_xs()
                                .text_color(c::text_muted())
                                .child(excerpt(&note.body, 180)),
                        );
                    }
                    row.into_any_element()
                }))
                .into_any_element(),
        };
        let settings_line = match &self.memory_view {
            Some(view) => format!(
                "Vault: {} · memory {} · capture {:?} · budget {} bytes",
                view.root,
                if view.settings.enabled { "on" } else { "off" },
                view.settings.capture,
                view.settings.budget_bytes
            ),
            None => "Vault loading…".into(),
        };
        let content = v_flex()
            .flex_1()
            .min_h_0()
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .flex_none()
                    .child(
                        div()
                            .flex_1()
                            .rounded_md()
                            .border_1()
                            .border_color(c::border_strong())
                            .bg(c::surface())
                            .px_1()
                            .child(Textarea::new(&self.memory_query).appearance(false)),
                    )
                    .child(
                        Button::new("memory-search")
                            .primary()
                            .small()
                            .icon(IconName::Search)
                            .label("Search")
                            .on_click(cx.listener(|this, _, _, cx| this.load_memory(cx))),
                    )
                    .child(
                        Button::new("memory-open-vault")
                            .small()
                            .label("Open vault")
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(app) = this.app_handle() {
                                    if let Err(error) = backend::memory_open(&app) {
                                        this.panel_error = Some(error);
                                        cx.notify();
                                    }
                                }
                            })),
                    ),
            )
            .child(
                div()
                    .px_3()
                    .text_xs()
                    .text_color(c::text_placeholder())
                    .child(settings_line),
            )
            .child(list)
            .child(
                v_flex()
                    .flex_none()
                    .border_t_1()
                    .border_color(c::border())
                    .p_3()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(c::text_muted())
                            .child("NEW NOTE"),
                    )
                    .child(
                        div()
                            .rounded_md()
                            .border_1()
                            .border_color(c::border_strong())
                            .bg(c::surface())
                            .px_1()
                            .child(Textarea::new(&self.memory_title).appearance(false)),
                    )
                    .child(
                        div()
                            .rounded_md()
                            .border_1()
                            .border_color(c::border_strong())
                            .bg(c::surface())
                            .px_1()
                            .child(Textarea::new(&self.memory_body).appearance(false)),
                    )
                    .child(
                        h_flex().child(div().flex_1()).child(
                            Button::new("memory-save")
                                .primary()
                                .small()
                                .label("Save note")
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.memory_save(window, cx)),
                                ),
                        ),
                    ),
            )
            .into_any_element();
        self.panel_frame("Memory", content, cx)
    }

    /// Shell settings, persisted in the shared preferences profile.
    pub(crate) fn settings_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let installed = |provider: Provider| {
            self.provider_list
                .as_ref()
                .and_then(|list| list.iter().find(|info| info.id == provider))
                .map(|info| info.installed)
        };
        let backend_line = match &self.backend {
            crate::Backend::Starting => "Agent backend starting…".into(),
            crate::Backend::Ready { .. } => {
                format!("Agent backend ready · {}", self.active_provider().label())
            }
            crate::Backend::Failed(error) => format!("Agent backend failed: {error}"),
        };
        let provider_rows: Vec<AnyElement> = Provider::ALL
            .into_iter()
            .enumerate()
            .map(|(ix, provider)| {
                let selected = provider == self.provider;
                let presence = match installed(provider) {
                    Some(true) => provider.command().to_owned(),
                    Some(false) => provider.missing(),
                    None => "checking…".into(),
                };
                h_flex()
                    .id(("settings-provider", ix))
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .rounded_md()
                    .cursor_pointer()
                    .when(selected, |d| d.bg(c::element_selected()))
                    .when(!selected, |d| d.hover(|s| s.bg(c::element_hover())))
                    .child(
                        Icon::new(if selected {
                            IconName::Check
                        } else {
                            IconName::Bot
                        })
                        .xsmall()
                        .text_color(if selected {
                            c::accent()
                        } else {
                            c::text_placeholder()
                        }),
                    )
                    .child(div().w(px(110.)).text_sm().child(provider.label()))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_xs()
                            .text_color(c::text_placeholder())
                            .child(presence),
                    )
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.set_default_provider(provider, cx)),
                    )
                    .into_any_element()
            })
            .collect();
        let section = |title: &'static str| {
            div()
                .pt_3()
                .text_xs()
                .font_semibold()
                .text_color(c::text_muted())
                .child(title)
        };
        let content = v_flex()
            .id("settings-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_3()
            .gap_1p5()
            .child(section("THEME"))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .children(c::AppTheme::ALL.iter().enumerate().map(|(ix, &theme)| {
                        let active = self.custom_theme_id.is_none() && self.theme == theme;
                        let btn = Button::new(("settings-theme", ix))
                            .small()
                            .label(theme.label());
                        let btn = if active { btn.primary() } else { btn };
                        btn.on_click(cx.listener(move |this, _, _, cx| {
                            this.set_theme(theme, cx);
                        }))
                    }))
                    .children(
                        self.installed_extensions
                            .iter()
                            .filter(|ext| ext.enabled)
                            .flat_map(|ext| ext.themes.iter())
                            .enumerate()
                            .map(|(ix, theme)| {
                                let tid = theme.id.clone();
                                let active = self.custom_theme_id.as_deref() == Some(tid.as_str());
                                let btn = Button::new(("settings-ext-theme", ix))
                                    .small()
                                    .label(theme.name.clone());
                                let btn = if active { btn.primary() } else { btn };
                                btn.on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_custom_theme(tid.clone(), cx);
                                }))
                            }),
                    )
                    .child(
                        Button::new("settings-browse-themes")
                            .ghost()
                            .small()
                            .icon(IconName::Globe)
                            .label("Browse Zed / VS Code Themes…")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_view(ViewKind::Extensions, cx);
                            })),
                    ),
            )
            .child(section("ICON THEME"))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .child({
                        let active = self.icon_theme_id.is_none();
                        let btn = Button::new("settings-icon-default")
                            .small()
                            .label("Default Icons");
                        let btn = if active { btn.primary() } else { btn };
                        btn.on_click(cx.listener(|this, _, _, cx| {
                            this.set_icon_theme(None, cx);
                        }))
                    })
                    .children(
                        self.installed_extensions
                            .iter()
                            .filter(|ext| ext.enabled)
                            .flat_map(|ext| ext.icon_themes.iter())
                            .enumerate()
                            .map(|(ix, theme)| {
                                let tid = theme.id.clone();
                                let active = self.icon_theme_id.as_deref() == Some(tid.as_str());
                                let btn = Button::new(("settings-ext-icon-theme", ix))
                                    .small()
                                    .label(theme.name.clone());
                                let btn = if active { btn.primary() } else { btn };
                                btn.on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_icon_theme(Some(tid.clone()), cx);
                                }))
                            }),
                    ),
            )
            .child(section("DEFAULT PROVIDER FOR NEW CONVERSATIONS"))
            .child(div().text_xs().text_color(c::text_placeholder()).child("Saved immediately. The open conversation keeps its provider — use the composer's provider menu to start one on another."))
            .children(provider_rows)
            .child(section("TOOL APPROVALS"))
            .child(
                h_flex()
                    .gap_2()
                    .child({
                        let button = Button::new("settings-ask").small().label("Ask before tools");
                        let button = if self.yolo { button } else { button.primary() };
                        button.on_click(cx.listener(|this, _, _, cx| {
                            this.yolo = false;
                            this.save_shell_preferences();
                            cx.notify();
                        }))
                    })
                    .child({
                        let button = Button::new("settings-auto").small().label("Auto-approve tools");
                        let button = if self.yolo { button.primary() } else { button };
                        button.on_click(cx.listener(|this, _, _, cx| {
                            this.yolo = true;
                            this.save_shell_preferences();
                            cx.notify();
                        }))
                    }),
            )
            .child(section("LANGUAGES & LSP TOOLCHAINS"))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(c::text_placeholder())
                            .child(
                                "Auto-detects project languages (Roblox Luau, Rust, TS/JS, Python, Go, C/C++, Zig, C#) and installs LSP servers + Roblox type definitions into Velum's managed tools folder.",
                            ),
                    )
                    .child(
                        Button::new("toolchains-rescan")
                            .ghost()
                            .xsmall()
                            .icon(IconName::RefreshCw)
                            .label("Rescan")
                            .on_click(cx.listener(|this, _, _, cx| this.scan_toolchains(cx))),
                    )
                    .when(
                        self.toolchains
                            .iter()
                            .any(|t| t.detected_in_workspace && !t.is_installed()),
                        |row| {
                            row.child(
                                Button::new("toolchains-install-all")
                                    .primary()
                                    .xsmall()
                                    .icon(IconName::Plus)
                                    .label("Install Detected")
                                    .disabled(!self.toolchain_installing.is_empty())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.install_all_detected_toolchains(cx);
                                    })),
                            )
                        },
                    ),
            )
            .when_some(self.toolchain_notice.clone(), |d, (msg, is_err)| {
                d.child(
                    div()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .bg(c::surface())
                        .border_1()
                        .border_color(if is_err { c::red() } else { c::green() })
                        .text_xs()
                        .text_color(if is_err { c::red() } else { c::green() })
                        .child(msg),
                )
            })
            .children(self.toolchains.iter().enumerate().map(|(ix, tc)| {
                let key = tc.spec.key.to_owned();
                let installing = self.toolchain_installing.contains(tc.spec.key);
                let installed = tc.is_installed();
                let (icon, color) = if installed {
                    (IconName::CircleCheck, c::green())
                } else if tc.detected_in_workspace {
                    (IconName::TriangleAlert, c::yellow())
                } else {
                    (IconName::Info, c::text_placeholder())
                };
                h_flex()
                    .id(("toolchain-row", ix))
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .rounded_md()
                    .bg(c::surface())
                    .border_1()
                    .border_color(if tc.detected_in_workspace && !installed {
                        c::yellow()
                    } else {
                        c::border()
                    })
                    .child(Icon::new(icon).xsmall().text_color(color))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_medium()
                                            .text_color(c::text())
                                            .child(tc.spec.name),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(c::text_placeholder())
                                            .child(tc.spec.server_name),
                                    )
                                    .when(tc.detected_in_workspace, |r| {
                                        r.child(
                                            div()
                                                .px_1p5()
                                                .rounded_full()
                                                .bg(c::element_selected())
                                                .text_xs()
                                                .text_color(c::accent())
                                                .child("Detected"),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(c::text_muted())
                                    .truncate()
                                    .child(tc.detail.clone()),
                            ),
                    )
                    .child({
                        let label = if installing {
                            "Installing…"
                        } else if installed {
                            "Reinstall"
                        } else {
                            "Install"
                        };
                        let btn = Button::new(("toolchain-install", ix))
                            .xsmall()
                            .label(label)
                            .disabled(installing);
                        let btn = if !installed && tc.detected_in_workspace {
                            btn.primary()
                        } else {
                            btn.ghost()
                        };
                        btn.on_click(cx.listener(move |this, _, _, cx| {
                            this.install_toolchain(key.clone(), cx);
                        }))
                    })
                    .into_any_element()
            }))
            .child(section("EDITOR & LSP"))
            .child(
                h_flex()
                    .gap_2()
                    .child({
                        let btn = Button::new("settings-format-on-save").small().label(
                            if self.format_on_save {
                                "Format on Save: On"
                            } else {
                                "Format on Save: Off"
                            },
                        );
                        let btn = if self.format_on_save {
                            btn.primary()
                        } else {
                            btn
                        };
                        btn.on_click(cx.listener(|this, _, _, cx| {
                            this.format_on_save = !this.format_on_save;
                            this.save_shell_preferences();
                            cx.notify();
                        }))
                    })
                    .child(
                        Button::new("settings-split-editor")
                            .small()
                            .label(if self.editor_split_open {
                                "Split Editor: Open"
                            } else {
                                "Split Editor: Closed"
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_split_editor(window, cx);
                            })),
                    )
                    .child(
                        Button::new("settings-soft-wrap")
                            .small()
                            .label(if self.soft_wrap {
                                "Soft Wrap: On"
                            } else {
                                "Soft Wrap: Off"
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_soft_wrap(window, cx);
                            })),
                    )
                    .child(
                        Button::new("settings-font-dec")
                            .small()
                            .label("A-")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.adjust_editor_font(-1., false, cx);
                            })),
                    )
                    .child(
                        Button::new("settings-font-reset")
                            .small()
                            .label(format!("{}px", self.editor_font_size.round() as i32))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.adjust_editor_font(0., true, cx);
                            })),
                    )
                    .child(
                        Button::new("settings-font-inc")
                            .small()
                            .label("A+")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.adjust_editor_font(1., false, cx);
                            })),
                    ),
            )
            .child(section("LAYOUT"))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("settings-sidebar")
                            .small()
                            .label(if self.sidebar_open { "Sidebar shown" } else { "Sidebar hidden" })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.sidebar_open = !this.sidebar_open;
                                this.save_shell_preferences();
                                cx.notify();
                            })),
                    ),
            )
            .child(section("WORKSPACE"))
            .child(div().text_xs().text_color(c::text_muted()).child(self.workspace_path()))
            .child(
                div().text_xs().text_color(c::text_placeholder()).child(if self.branch.is_empty() {
                    "Not a git repository (or detached HEAD).".into()
                } else {
                    format!("Branch: {}", self.branch)
                }),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("settings-open-folder")
                            .small()
                            .label("Open folder")
                            .on_click(cx.listener(|this, _, _, cx| this.open_workspace_folder(cx))),
                    )
                    .child(
                        Button::new("settings-open-terminal")
                            .small()
                            .label("Open terminal")
                            .on_click(cx.listener(|this, _, window, cx| this.open_terminal(window, cx))),
                    ),
            )
            .child(section("UPDATES & VERSION"))
            .child(
                div()
                    .text_xs()
                    .text_color(c::text_muted())
                    .child(format!(
                        "VelumCode 2.0 · v{} · github.com/{}",
                        crate::updater::CURRENT_VERSION,
                        crate::updater::REPO_SLUG
                    )),
            )
            .child({
                let (status_line, status_color) = match &self.update_state {
                    crate::updater::UpdateState::Idle => (
                        "Automatic GitHub Release checks run on startup.".to_owned(),
                        c::text_placeholder(),
                    ),
                    crate::updater::UpdateState::Checking => (
                        "Checking GitHub Releases for updates…".to_owned(),
                        c::accent(),
                    ),
                    crate::updater::UpdateState::UpToDate { latest: Some(v) } => (
                        format!("You're up to date (latest release: v{v})."),
                        c::green(),
                    ),
                    crate::updater::UpdateState::UpToDate { latest: None } => (
                        format!(
                            "You're on v{} (no newer GitHub release published yet).",
                            crate::updater::CURRENT_VERSION
                        ),
                        c::green(),
                    ),
                    crate::updater::UpdateState::Available(info) => {
                        let size = info
                            .size_bytes
                            .map(|b| format!(" · {}", crate::updater::format_size(b)))
                            .unwrap_or_default();
                        let verified = if info.sha256.is_some() {
                            " · SHA-256 verified"
                        } else {
                            ""
                        };
                        (
                            format!("Update v{} available{size}{verified}", info.version),
                            c::green(),
                        )
                    }
                    crate::updater::UpdateState::Downloading { version } => (
                        format!("Downloading VelumCode v{version} installer & verifying SHA-256…"),
                        c::accent(),
                    ),
                    crate::updater::UpdateState::Installing { version } => (
                        format!("Launching silent upgrade to v{version} — restarting…"),
                        c::accent(),
                    ),
                    crate::updater::UpdateState::Error(err) => (err.clone(), c::red()),
                };
                let release_notes = match &self.update_state {
                    crate::updater::UpdateState::Available(info) if !info.notes.is_empty() => {
                        Some(excerpt(&info.notes, 280))
                    }
                    _ => None,
                };
                let available_version = match &self.update_state {
                    crate::updater::UpdateState::Available(info) => Some(info.version.clone()),
                    _ => None,
                };
                let release_url = match &self.update_state {
                    crate::updater::UpdateState::Available(info) => info.release_url.clone(),
                    _ => crate::updater::RELEASES_PAGE_URL.to_owned(),
                };
                let busy = matches!(
                    self.update_state,
                    crate::updater::UpdateState::Checking
                        | crate::updater::UpdateState::Downloading { .. }
                        | crate::updater::UpdateState::Installing { .. }
                );
                v_flex()
                    .gap_2()
                    .child(div().text_xs().text_color(status_color).child(status_line))
                    .when_some(release_notes, |d, notes| {
                        d.child(
                            div()
                                .rounded_md()
                                .border_1()
                                .border_color(c::border())
                                .bg(c::surface())
                                .px_2p5()
                                .py_2()
                                .text_xs()
                                .text_color(c::text_muted())
                                .child(notes),
                        )
                    })
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                Button::new("settings-auto-updates")
                                    .small()
                                    .label(if self.auto_check_updates {
                                        "Auto-check on startup: On"
                                    } else {
                                        "Auto-check on startup: Off"
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.auto_check_updates = !this.auto_check_updates;
                                        this.save_shell_preferences();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("settings-check-updates")
                                    .small()
                                    .disabled(busy)
                                    .label(if matches!(
                                        self.update_state,
                                        crate::updater::UpdateState::Checking
                                    ) {
                                        "Checking…"
                                    } else {
                                        "Check for Updates"
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.check_for_updates(true, cx);
                                    })),
                            )
                            .when_some(available_version, |d, ver| {
                                d.child(
                                    Button::new("settings-install-update")
                                        .small()
                                        .primary()
                                        .label(format!("Download & Install v{ver}"))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.install_available_update(cx);
                                        })),
                                )
                            })
                            .child(
                                Button::new("settings-open-releases")
                                    .small()
                                    .label("GitHub Releases")
                                    .on_click(move |_, _, _| {
                                        crate::updater::open_releases_page(&release_url);
                                    }),
                            ),
                    )
            })
            .child(section("BACKEND"))
            .child(div().text_xs().text_color(c::text_muted()).child(backend_line))
            .child(div().text_xs().text_color(c::text_placeholder()).child("Shell settings live under settings.gpui in appearance.json, shared with the WebView app."))
            .into_any_element();
        self.panel_frame("Settings", content, cx)
    }

    /// Zed & VS Code (Open VSX) Extensions Marketplace + Velum Command Plugins.
    pub(crate) fn extensions_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let installed_ids: std::collections::HashSet<&str> = self
            .installed_extensions
            .iter()
            .map(|e| e.id.as_str())
            .collect();

        let tab_btn = |id: &'static str, label: String, tab: ExtensionsTab| {
            let active = self.extensions_tab == tab;
            let btn = Button::new(id).small().label(label);
            let btn = if active { btn.primary() } else { btn.ghost() };
            btn.on_click(cx.listener(move |this, _, _, cx| {
                this.switch_extensions_tab(tab, cx);
            }))
        };

        let header = h_flex()
            .flex_wrap()
            .gap_1p5()
            .pb_2()
            .border_b_1()
            .border_color(c::border())
            .child(tab_btn(
                "ext-tab-zed",
                "Zed Extensions".into(),
                ExtensionsTab::BrowseZed,
            ))
            .child(tab_btn(
                "ext-tab-vsx",
                "VS Code (Open VSX)".into(),
                ExtensionsTab::BrowseOpenVsx,
            ))
            .child(tab_btn(
                "ext-tab-installed",
                format!("Installed ({})", self.installed_extensions.len()),
                ExtensionsTab::Installed,
            ))
            .child(tab_btn(
                "ext-tab-velum",
                format!("Velum Plugins ({})", self.velum_plugins.len()),
                ExtensionsTab::VelumPlugins,
            ))
            .child(div().flex_1())
            .child(
                Button::new("ext-open-folder")
                    .ghost()
                    .xsmall()
                    .icon(IconName::FolderOpen)
                    .label("Folder")
                    .on_click(cx.listener(|this, _, _, _| this.open_extensions_folder())),
            )
            .child(
                Button::new("ext-refresh")
                    .ghost()
                    .xsmall()
                    .icon(IconName::RefreshCw)
                    .label("Refresh")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.extensions_loaded_once = false;
                        this.refresh_extensions_view(cx);
                    })),
            );

        let notice = self.extensions_notice.clone().map(|(msg, is_err)| {
            div()
                .px_2p5()
                .py_1p5()
                .rounded_md()
                .bg(c::surface())
                .border_1()
                .border_color(if is_err { c::red() } else { c::accent() })
                .text_xs()
                .text_color(if is_err { c::red() } else { c::text() })
                .child(msg)
        });

        let body: AnyElement = match self.extensions_tab {
            ExtensionsTab::BrowseZed | ExtensionsTab::BrowseOpenVsx => {
                let quick_queries = [
                    "dracula",
                    "gruvbox",
                    "nord",
                    "catppuccin",
                    "rose pine",
                    "kanagawa",
                    "solarized",
                    "material",
                    "python",
                    "rust",
                ];
                let source_hint = match self.extensions_tab {
                    ExtensionsTab::BrowseZed => {
                        "Live Zed Extensions Registry (api.zed.dev) — installs Zed color themes, icon themes (Material Icon Theme, Catppuccin Icons, etc.), and language file associations natively."
                    }
                    _ => {
                        "Live Open VSX Registry (VS Code .vsix marketplace) — installs VS Code color themes, file icon packs, and language file associations natively."
                    }
                };
                let cards: Vec<AnyElement> = if self.extensions_loading {
                    vec![div()
                        .py_6()
                        .text_sm()
                        .text_color(c::text_muted())
                        .child("Searching registry…")
                        .into_any_element()]
                } else if self.extensions_results.is_empty() {
                    vec![div()
                        .py_6()
                        .text_sm()
                        .text_color(c::text_placeholder())
                        .child("No matching extensions found. Try another search term.")
                        .into_any_element()]
                } else {
                    self.extensions_results
                        .iter()
                        .enumerate()
                        .map(|(ix, item)| {
                            let is_installed = installed_ids.contains(item.id.as_str());
                            let is_installing = self.extensions_installing.contains(&item.id);
                            let item_clone = item.clone();
                            let installed_themes: Vec<extensions::InstalledTheme> = self
                                .installed_extensions
                                .iter()
                                .find(|e| e.id == item.id && e.enabled)
                                .map(|e| e.themes.clone())
                                .unwrap_or_default();
                            let installed_icon_themes: Vec<extensions::InstalledIconTheme> = self
                                .installed_extensions
                                .iter()
                                .find(|e| e.id == item.id && e.enabled)
                                .map(|e| e.icon_themes.clone())
                                .unwrap_or_default();

                            v_flex()
                                .id(("ext-card", ix))
                                .p_2p5()
                                .gap_1p5()
                                .rounded_lg()
                                .bg(c::surface())
                                .border_1()
                                .border_color(if is_installed {
                                    c::accent()
                                } else {
                                    c::border()
                                })
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .items_center()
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
                                                                .text_sm()
                                                                .font_semibold()
                                                                .text_color(c::text())
                                                                .truncate()
                                                                .child(item.name.clone()),
                                                        )
                                                        .child(
                                                            div()
                                                                .px_1p5()
                                                                .py_0p5()
                                                                .rounded_sm()
                                                                .bg(c::element())
                                                                .text_xs()
                                                                .text_color(c::accent())
                                                                .child(item.source.short_badge()),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .text_color(c::text_placeholder())
                                                                .child(format!("v{}", item.version)),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(c::text_muted())
                                                        .truncate()
                                                        .child(if item.description.is_empty() {
                                                            "No description provided.".to_owned()
                                                        } else {
                                                            item.description.clone()
                                                        }),
                                                ),
                                        )
                                        .child({
                                            let label = if is_installing {
                                                "Installing…"
                                            } else if is_installed {
                                                "Reinstall"
                                            } else {
                                                "Install"
                                            };
                                            let btn = Button::new(("ext-install", ix))
                                                .small()
                                                .label(label)
                                                .disabled(is_installing);
                                            let btn = if is_installed {
                                                btn.ghost()
                                            } else {
                                                btn.primary()
                                            };
                                            btn.on_click(cx.listener(move |this, _, _, cx| {
                                                this.install_extension(item_clone.clone(), cx);
                                            }))
                                        }),
                                )
                                .child(
                                    h_flex()
                                        .flex_wrap()
                                        .gap_1p5()
                                        .items_center()
                                        .text_xs()
                                        .text_color(c::text_placeholder())
                                        .child(format!("by {}", item.author))
                                        .child("·")
                                        .child(format!(
                                            "{} downloads",
                                            extensions::format_downloads(item.downloads)
                                        ))
                                        .children(item.provides.iter().map(|tag| {
                                            div()
                                                .px_1p5()
                                                .rounded_sm()
                                                .bg(c::bg())
                                                .text_color(c::text_muted())
                                                .child(tag.clone())
                                        })),
                                )
                                .when(!installed_themes.is_empty(), |card| {
                                    card.child(
                                        h_flex()
                                            .flex_wrap()
                                            .gap_1p5()
                                            .pt_1()
                                            .children(installed_themes.into_iter().enumerate().map(
                                                |(tix, theme)| {
                                                    let tid = theme.id.clone();
                                                    let active = self.custom_theme_id.as_deref()
                                                        == Some(tid.as_str());
                                                    let swatch = rgb(theme.palette.accent);
                                                    let bg_dot = rgb(theme.palette.editor_dark);
                                                    h_flex()
                                                        .id(("ext-apply-theme", ix * 32 + tix))
                                                        .gap_1()
                                                        .items_center()
                                                        .px_2()
                                                        .py_0p5()
                                                        .rounded_md()
                                                        .cursor_pointer()
                                                        .border_1()
                                                        .border_color(if active {
                                                            c::accent()
                                                        } else {
                                                            c::border_strong()
                                                        })
                                                        .bg(if active {
                                                            c::element_selected()
                                                        } else {
                                                            c::bg()
                                                        })
                                                        .hover(|s| s.bg(c::element_hover()))
                                                        .child(
                                                            div()
                                                                .size(px(10.))
                                                                .rounded_full()
                                                                .bg(bg_dot)
                                                                .border_1()
                                                                .border_color(swatch),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .text_color(if active {
                                                                    c::text()
                                                                } else {
                                                                    c::text_muted()
                                                                })
                                                                .child(if active {
                                                                    format!("✓ {}", theme.name)
                                                                } else {
                                                                    format!("Apply {}", theme.name)
                                                                }),
                                                        )
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                this.set_custom_theme(
                                                                    tid.clone(),
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                },
                                            )),
                                    )
                                })
                                .when(!installed_icon_themes.is_empty(), |card| {
                                    card.child(
                                        h_flex()
                                            .flex_wrap()
                                            .gap_1p5()
                                            .pt_1()
                                            .children(
                                                installed_icon_themes.into_iter().enumerate().map(
                                                    |(iix, itheme)| {
                                                        let tid = itheme.id.clone();
                                                        let active = self.icon_theme_id.as_deref()
                                                            == Some(tid.as_str());
                                                        h_flex()
                                                            .id((
                                                                "ext-apply-icon",
                                                                ix * 32 + iix,
                                                            ))
                                                            .gap_1()
                                                            .items_center()
                                                            .px_2()
                                                            .py_0p5()
                                                            .rounded_md()
                                                            .cursor_pointer()
                                                            .border_1()
                                                            .border_color(if active {
                                                                c::accent()
                                                            } else {
                                                                c::border_strong()
                                                            })
                                                            .bg(if active {
                                                                c::element_selected()
                                                            } else {
                                                                c::bg()
                                                            })
                                                            .hover(|s| s.bg(c::element_hover()))
                                                            .child(
                                                                Icon::new(IconName::FolderOpen)
                                                                    .xsmall()
                                                                    .text_color(if active {
                                                                        c::accent()
                                                                    } else {
                                                                        c::text_muted()
                                                                    }),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .text_color(if active {
                                                                        c::text()
                                                                    } else {
                                                                        c::text_muted()
                                                                    })
                                                                    .child(if active {
                                                                        format!(
                                                                            "✓ Icons: {}",
                                                                            itheme.name
                                                                        )
                                                                    } else {
                                                                        format!(
                                                                            "Apply Icons: {}",
                                                                            itheme.name
                                                                        )
                                                                    }),
                                                            )
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    this.set_icon_theme(
                                                                        Some(tid.clone()),
                                                                        cx,
                                                                    );
                                                                },
                                                            ))
                                                    },
                                                ),
                                            ),
                                    )
                                })
                                .into_any_element()
                        })
                        .collect()
                };

                v_flex()
                    .gap_2()
                    .child(div().text_xs().text_color(c::text_placeholder()).child(source_hint))
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(Textarea::new(&self.extensions_query).appearance(true)),
                            )
                            .child(
                                Button::new("ext-search-btn")
                                    .primary()
                                    .small()
                                    .icon(IconName::Search)
                                    .label("Search")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let q = this.extensions_query.read(cx).value().to_string();
                                        this.search_extensions(q, cx);
                                    })),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_1()
                            .children(quick_queries.iter().enumerate().map(|(ix, &term)| {
                                Button::new(("ext-chip", ix))
                                    .ghost()
                                    .xsmall()
                                    .label(term)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.extensions_query
                                            .update(cx, |s, cx| s.set_value(term, window, cx));
                                        this.search_extensions(term.to_owned(), cx);
                                    }))
                            })),
                    )
                    .children(cards)
                    .into_any_element()
            }
            ExtensionsTab::Installed => {
                if self.installed_extensions.is_empty() {
                    v_flex()
                        .py_6()
                        .gap_2()
                        .child(
                            div()
                                .text_sm()
                                .text_color(c::text_muted())
                                .child("No Zed or VS Code extensions installed yet."),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(c::text_placeholder())
                                .child("Switch to Zed Extensions or VS Code (Open VSX) above to install themes and language associations in one click."),
                        )
                        .into_any_element()
                } else {
                    v_flex()
                        .gap_2()
                        .when(self.custom_theme_id.is_some() || self.icon_theme_id.is_some(), |d| {
                            d.child(
                                h_flex()
                                    .flex_wrap()
                                    .px_2p5()
                                    .py_1p5()
                                    .rounded_md()
                                    .bg(c::surface())
                                    .border_1()
                                    .border_color(c::border())
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_xs()
                                            .text_color(c::text_muted())
                                            .child("Extension theme / icon pack active."),
                                    )
                                    .when(self.custom_theme_id.is_some(), |r| {
                                        r.child(
                                            Button::new("ext-reset-theme")
                                                .ghost()
                                                .xsmall()
                                                .label("Reset to One Dark")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.set_theme(c::AppTheme::OneDark, cx);
                                                })),
                                        )
                                    })
                                    .when(self.icon_theme_id.is_some(), |r| {
                                        r.child(
                                            Button::new("ext-reset-icons")
                                                .ghost()
                                                .xsmall()
                                                .label("Reset Icons")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.set_icon_theme(None, cx);
                                                })),
                                        )
                                    }),
                            )
                        })
                        .children(self.installed_extensions.iter().enumerate().map(|(ix, ext)| {
                            let id_toggle = ext.id.clone();
                            let id_remove = ext.id.clone();
                            let next_enabled = !ext.enabled;
                            v_flex()
                                .id(("ext-inst", ix))
                                .p_2p5()
                                .gap_1p5()
                                .rounded_lg()
                                .bg(c::surface())
                                .border_1()
                                .border_color(c::border())
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .items_center()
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
                                                                .text_sm()
                                                                .font_semibold()
                                                                .text_color(if ext.enabled {
                                                                    c::text()
                                                                } else {
                                                                    c::text_placeholder()
                                                                })
                                                                .child(ext.name.clone()),
                                                        )
                                                        .child(
                                                            div()
                                                                .px_1p5()
                                                                .rounded_sm()
                                                                .bg(c::element())
                                                                .text_xs()
                                                                .text_color(c::accent())
                                                                .child(ext.source.short_badge()),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .text_color(c::text_placeholder())
                                                                .child(format!(
                                                                    "v{} · by {}",
                                                                    ext.version, ext.author
                                                                )),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(c::text_muted())
                                                        .truncate()
                                                        .child(ext.description.clone()),
                                                ),
                                        )
                                        .child(
                                            Button::new(("ext-toggle", ix))
                                                .ghost()
                                                .xsmall()
                                                .label(if ext.enabled { "Disable" } else { "Enable" })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.toggle_extension_enabled(
                                                        id_toggle.clone(),
                                                        next_enabled,
                                                        cx,
                                                    );
                                                })),
                                        )
                                        .child(
                                            Button::new(("ext-uninstall", ix))
                                                .ghost()
                                                .xsmall()
                                                .label("Uninstall")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.remove_extension(id_remove.clone(), cx);
                                                })),
                                        ),
                                )
                                .when(!ext.file_associations.is_empty(), |card| {
                                    let exts: Vec<String> = ext
                                        .file_associations
                                        .iter()
                                        .take(10)
                                        .map(|(e, l)| format!(".{e}→{l}"))
                                        .collect();
                                    card.child(
                                        div()
                                            .text_xs()
                                            .text_color(c::text_placeholder())
                                            .child(format!("File types: {}", exts.join("  "))),
                                    )
                                })
                                .when(ext.enabled && !ext.themes.is_empty(), |card| {
                                    card.child(
                                        h_flex()
                                            .flex_wrap()
                                            .gap_1p5()
                                            .pt_0p5()
                                            .children(ext.themes.iter().enumerate().map(
                                                |(tix, theme)| {
                                                    let tid = theme.id.clone();
                                                    let active = self.custom_theme_id.as_deref()
                                                        == Some(tid.as_str());
                                                    let swatch = rgb(theme.palette.accent);
                                                    let bg_dot = rgb(theme.palette.editor_dark);
                                                    h_flex()
                                                        .id(("ext-inst-theme", ix * 32 + tix))
                                                        .gap_1()
                                                        .items_center()
                                                        .px_2()
                                                        .py_0p5()
                                                        .rounded_md()
                                                        .cursor_pointer()
                                                        .border_1()
                                                        .border_color(if active {
                                                            c::accent()
                                                        } else {
                                                            c::border_strong()
                                                        })
                                                        .bg(if active {
                                                            c::element_selected()
                                                        } else {
                                                            c::bg()
                                                        })
                                                        .hover(|s| s.bg(c::element_hover()))
                                                        .child(
                                                            div()
                                                                .size(px(10.))
                                                                .rounded_full()
                                                                .bg(bg_dot)
                                                                .border_1()
                                                                .border_color(swatch),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .text_color(if active {
                                                                    c::text()
                                                                } else {
                                                                    c::text_muted()
                                                                })
                                                                .child(if active {
                                                                    format!("✓ {}", theme.name)
                                                                } else {
                                                                    format!("Apply {}", theme.name)
                                                                }),
                                                        )
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                this.set_custom_theme(
                                                                    tid.clone(),
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                },
                                            )),
                                    )
                                })
                                .when(ext.enabled && !ext.icon_themes.is_empty(), |card| {
                                    card.child(
                                        h_flex()
                                            .flex_wrap()
                                            .gap_1p5()
                                            .pt_0p5()
                                            .children(ext.icon_themes.iter().enumerate().map(
                                                |(iix, itheme)| {
                                                    let tid = itheme.id.clone();
                                                    let active = self.icon_theme_id.as_deref()
                                                        == Some(tid.as_str());
                                                    h_flex()
                                                        .id(("ext-inst-icon", ix * 32 + iix))
                                                        .gap_1()
                                                        .items_center()
                                                        .px_2()
                                                        .py_0p5()
                                                        .rounded_md()
                                                        .cursor_pointer()
                                                        .border_1()
                                                        .border_color(if active {
                                                            c::accent()
                                                        } else {
                                                            c::border_strong()
                                                        })
                                                        .bg(if active {
                                                            c::element_selected()
                                                        } else {
                                                            c::bg()
                                                        })
                                                        .hover(|s| s.bg(c::element_hover()))
                                                        .child(
                                                            Icon::new(IconName::FolderOpen)
                                                                .xsmall()
                                                                .text_color(if active {
                                                                    c::accent()
                                                                } else {
                                                                    c::text_muted()
                                                                }),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .text_color(if active {
                                                                    c::text()
                                                                } else {
                                                                    c::text_muted()
                                                                })
                                                                .child(if active {
                                                                    format!(
                                                                        "✓ Icons: {}",
                                                                        itheme.name
                                                                    )
                                                                } else {
                                                                    format!(
                                                                        "Apply Icons: {}",
                                                                        itheme.name
                                                                    )
                                                                }),
                                                        )
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                this.set_icon_theme(
                                                                    Some(tid.clone()),
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                },
                                            )),
                                    )
                                })
                        }))
                        .into_any_element()
                }
            }
            ExtensionsTab::VelumPlugins => v_flex()
                .gap_2()
                .child(
                    div()
                        .text_xs()
                        .text_color(c::text_placeholder())
                        .child("Install sandboxed Velum command plugins (velum-plugin.json + index.js) from any public GitHub repository."),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Textarea::new(&self.plugin_repo_input).appearance(true)),
                        )
                        .child(
                            Button::new("velum-plugin-preview")
                                .primary()
                                .small()
                                .disabled(self.plugin_busy)
                                .label(if self.plugin_busy { "Checking…" } else { "Review GitHub Repo" })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.preview_velum_plugin(cx);
                                })),
                        ),
                )
                .when_some(self.plugin_preview.clone(), |d, preview| {
                    let perms = if preview.manifest.permissions.is_empty() {
                        "None".to_owned()
                    } else {
                        preview.manifest.permissions.join(", ")
                    };
                    let cmds: Vec<String> = preview
                        .manifest
                        .commands
                        .iter()
                        .map(|c| c.title.clone())
                        .collect();
                    d.child(
                        v_flex()
                            .p_2p5()
                            .gap_1p5()
                            .rounded_lg()
                            .bg(c::surface())
                            .border_1()
                            .border_color(c::accent())
                            .child(
                                div()
                                    .text_sm()
                                    .font_semibold()
                                    .text_color(c::text())
                                    .child(format!(
                                        "{} v{} by {}",
                                        preview.manifest.name,
                                        preview.manifest.version,
                                        preview.manifest.author
                                    )),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(c::text_muted())
                                    .child(preview.manifest.description.clone()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(c::text_placeholder())
                                    .child(format!(
                                        "Permissions: {perms} · Commands: {}",
                                        cmds.join(", ")
                                    )),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        Button::new("velum-plugin-confirm")
                                            .primary()
                                            .small()
                                            .disabled(self.plugin_busy)
                                            .label("Install Plugin")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.install_velum_plugin(cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("velum-plugin-cancel")
                                            .ghost()
                                            .small()
                                            .label("Cancel")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.plugin_preview = None;
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    )
                })
                .when(self.velum_plugins.is_empty(), |d| {
                    d.child(
                        div()
                            .py_4()
                            .text_xs()
                            .text_color(c::text_placeholder())
                            .child("No Velum command plugins installed yet."),
                    )
                })
                .children(self.velum_plugins.iter().enumerate().map(|(ix, plugin)| {
                    let id_toggle = plugin.manifest.id.clone();
                    let id_remove = plugin.manifest.id.clone();
                    let next_enabled = !plugin.enabled;
                    h_flex()
                        .id(("vplugin-row", ix))
                        .p_2p5()
                        .gap_2()
                        .items_center()
                        .rounded_lg()
                        .bg(c::surface())
                        .border_1()
                        .border_color(c::border())
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_semibold()
                                        .text_color(if plugin.enabled {
                                            c::text()
                                        } else {
                                            c::text_placeholder()
                                        })
                                        .child(format!(
                                            "{} v{}",
                                            plugin.manifest.name, plugin.manifest.version
                                        )),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(c::text_muted())
                                        .truncate()
                                        .child(plugin.manifest.description.clone()),
                                ),
                        )
                        .child(
                            Button::new(("vplugin-toggle", ix))
                                .ghost()
                                .xsmall()
                                .label(if plugin.enabled { "Disable" } else { "Enable" })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_velum_plugin(id_toggle.clone(), next_enabled, cx);
                                })),
                        )
                        .child(
                            Button::new(("vplugin-remove", ix))
                                .ghost()
                                .xsmall()
                                .label("Remove")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.remove_velum_plugin(id_remove.clone(), cx);
                                })),
                        )
                }))
                .into_any_element(),
        };

        let content = v_flex()
            .id("extensions-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_3()
            .gap_2p5()
            .child(header)
            .when_some(notice, |d, n| d.child(n))
            .child(body)
            .into_any_element();
        self.panel_frame("Extensions & Plugins", content, cx)
    }

    /// Command palette overlay, shown above the composer while open.
    pub(crate) fn palette_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.palette_open {
            return div().into_any_element();
        }
        let items = self.palette_items(cx);
        let total = items.len();
        let visible_len = total.min(14);
        let selected = if visible_len == 0 {
            0
        } else {
            self.modal_selected_index.min(visible_len - 1)
        };
        let rows: Vec<AnyElement> = items
            .into_iter()
            .take(14)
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
            .flex_none()
            .bg(c::bg())
            .px_6()
            .pb_2()
            .flex()
            .justify_center()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .rounded_lg()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::surface())
                    .shadow_md()
                    .p_1()
                    .gap_0p5()
                    .child(
                        div()
                            .rounded_md()
                            .border_1()
                            .border_color(c::border_strong())
                            .bg(c::bg())
                            .px_1()
                            .child(Textarea::new(&self.palette_query).appearance(false)),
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
                    .children(rows)
                    .when(total > 14, |d| {
                        d.child(
                            div()
                                .px_2()
                                .py_1()
                                .text_xs()
                                .text_color(c::text_placeholder())
                                .child(format!("…and {} more — keep typing", total - 14)),
                        )
                    }),
            )
            .into_any_element()
    }

    /// Live LSP problems and session notices; click any row to jump to it.
    pub(crate) fn notifications_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.notifications_open {
            return div().into_any_element();
        }
        let problems = self.editor.read(cx).problems();
        let problem_rows: Vec<AnyElement> = problems
            .into_iter()
            .take(25)
            .enumerate()
            .map(|(ix, prob)| {
                let path = prob.path.clone();
                let line = prob.line;
                let col = prob.column;
                let (icon, color) = match prob.severity {
                    gpui_component::highlighter::DiagnosticSeverity::Error => {
                        (IconName::CircleX, c::red())
                    }
                    gpui_component::highlighter::DiagnosticSeverity::Warning => {
                        (IconName::TriangleAlert, c::yellow())
                    }
                    _ => (IconName::Info, c::accent()),
                };
                h_flex()
                    .id(("lsp-problem", ix))
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|s| s.bg(c::element_hover()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.notifications_open = false;
                        this.open_in_editor(path.clone(), Some(line), Some(col), window, cx);
                    }))
                    .child(Icon::new(icon).xsmall().text_color(color))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_xs()
                            .text_color(c::text())
                            .child(prob.message),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(c::text_placeholder())
                            .child(format!("{}:{}:{}", prob.rel, line, col)),
                    )
                    .into_any_element()
            })
            .collect();
        let rows: Vec<AnyElement> = self
            .notifications
            .iter()
            .rev()
            .take(20)
            .enumerate()
            .map(|(ix, note)| {
                let tab = note.tab.clone();
                h_flex()
                    .id(("notification", ix))
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|s| s.bg(c::element_hover()))
                    .child(
                        Icon::new(if note.error {
                            IconName::CircleX
                        } else {
                            IconName::Info
                        })
                        .xsmall()
                        .text_color(if note.error {
                            c::red()
                        } else {
                            c::text_placeholder()
                        }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(c::text_muted())
                            .child(note.text.clone()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(tab) = &tab {
                            if let Some(pos) = this
                                .threads
                                .iter()
                                .position(|t| t.tab.as_deref() == Some(tab.as_str()))
                            {
                                this.notifications_open = false;
                                this.select(pos, cx);
                            }
                        }
                    }))
                    .into_any_element()
            })
            .collect();
        let has_problems = !problem_rows.is_empty();
        div()
            .flex_none()
            .bg(c::bg())
            .px_6()
            .pb_2()
            .flex()
            .justify_center()
            .child(
                v_flex()
                    .id("problems-and-notifications")
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .max_h(px(420.))
                    .overflow_y_scroll()
                    .rounded_lg()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::surface())
                    .shadow_md()
                    .p_1()
                    .gap_0p5()
                    .when(has_problems, |d| {
                        d.child(
                            div()
                                .px_2()
                                .py_1()
                                .text_xs()
                                .font_semibold()
                                .text_color(c::text_muted())
                                .child(format!("PROBLEMS ({})", problem_rows.len())),
                        )
                        .children(problem_rows)
                        .child(div().my_1().h(px(1.)).bg(c::border()))
                    })
                    .child(
                        h_flex()
                            .px_2()
                            .py_1()
                            .child(
                                div()
                                    .flex_1()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(c::text_muted())
                                    .child("NOTIFICATIONS"),
                            )
                            .child(
                                Button::new("notifications-clear")
                                    .ghost()
                                    .xsmall()
                                    .label("Clear")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.notifications.clear();
                                        cx.notify();
                                    })),
                            ),
                    )
                    .when(rows.is_empty(), |d| {
                        d.child(
                            div()
                                .px_2()
                                .py_2()
                                .text_xs()
                                .text_color(c::text_muted())
                                .child("No notifications yet."),
                        )
                    })
                    .children(rows),
            )
            .into_any_element()
    }

    /// The agent toolbar's "More" menu.
    pub(crate) fn more_menu_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.more_menu {
            return div().into_any_element();
        }
        let row = |id: &'static str, label: &'static str| {
            h_flex()
                .id(id)
                .px_2()
                .py_1p5()
                .rounded_md()
                .cursor_pointer()
                .text_sm()
                .hover(|s| s.bg(c::element_hover()))
                .child(label)
        };
        div()
            .flex_none()
            .bg(c::bg())
            .px_6()
            .pt_2()
            .flex()
            .justify_center()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .rounded_lg()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::surface())
                    .shadow_md()
                    .p_1()
                    .gap_0p5()
                    .child(
                        row("more-new", "New thread").on_click(cx.listener(|this, _, _, cx| {
                            this.more_menu = false;
                            this.new_thread(cx);
                        })),
                    )
                    .child(row("more-stop", "Stop current turn").on_click(cx.listener(
                        |this, _, _, cx| {
                            this.more_menu = false;
                            this.stop(cx);
                        },
                    )))
                    .child(row("more-close", "Close this thread").on_click(cx.listener(
                        |this, _, _, cx| {
                            this.close_thread(cx);
                        },
                    ))),
            )
            .into_any_element()
    }

    /// Fuzzy Quick File Opener (`Ctrl+P`), floating above the workspace.
    pub(crate) fn quick_open_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.quick_open_open {
            return div().into_any_element();
        }
        let query = self.quick_open_query.read(cx).value().to_string();
        let matches = crate::explorer::filter_files(&self.workspace_files, &query, 18);
        let selected = if matches.is_empty() {
            0
        } else {
            self.modal_selected_index.min(matches.len() - 1)
        };
        let rows: Vec<AnyElement> = matches
            .into_iter()
            .enumerate()
            .map(|(ix, file)| {
                let path = file.path.clone();
                let rel = file.rel.clone();
                let lang = crate::languages::detect_for_path(&path, None);
                let icon_path = crate::extensions::resolve_file_icon(&path);
                h_flex()
                    .id(("quick-open-row", ix))
                    .gap_2()
                    .px_2p5()
                    .py_1p5()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|s| s.bg(c::element_hover()))
                    .when(ix == selected, |d| d.bg(c::element_selected()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.quick_open_open = false;
                        this.quick_open_query
                            .update(cx, |s, cx| s.set_value("", window, cx));
                        this.open_in_editor(path.clone(), None, None, window, cx);
                    }))
                    .child(if let Some(icon_path) = icon_path {
                        img(icon_path)
                            .size(px(15.))
                            .object_fit(ObjectFit::Contain)
                            .flex_none()
                            .into_any_element()
                    } else {
                        div()
                            .size(px(7.))
                            .rounded_full()
                            .bg(lang.hsla())
                            .flex_none()
                            .into_any_element()
                    })
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_sm()
                            .text_color(c::text())
                            .child(rel),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(c::text_placeholder())
                            .child(lang.label),
                    )
                    .into_any_element()
            })
            .collect();

        div()
            .absolute()
            .top(px(46.))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .px_6()
            .child(
                v_flex()
                    .w(px(580.))
                    .max_w_full()
                    .rounded_lg()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::surface())
                    .shadow_lg()
                    .occlude()
                    .p_2()
                    .gap_1p5()
                    .child(
                        h_flex()
                            .gap_2()
                            .px_1()
                            .child(Icon::new(IconName::Search).small().text_color(c::accent()))
                            .child(
                                div().flex_1().child(
                                    Textarea::new(&self.quick_open_query)
                                        .appearance(false)
                                        .bordered(false),
                                ),
                            )
                            .child(
                                Button::new("quick-open-close")
                                    .ghost()
                                    .xsmall()
                                    .icon(KitIcon::X)
                                    .tooltip("Close (Esc)")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_quick_open(window, cx);
                                    })),
                            ),
                    )
                    .child(div().h(px(1.)).bg(c::border()))
                    .when(self.quick_open_loading && rows.is_empty(), |d| {
                        d.child(
                            div()
                                .px_2()
                                .py_2()
                                .text_xs()
                                .text_color(c::text_muted())
                                .child("Indexing workspace files…"),
                        )
                    })
                    .when(!self.quick_open_loading && rows.is_empty(), |d| {
                        d.child(
                            div()
                                .px_2()
                                .py_2()
                                .text_xs()
                                .text_color(c::text_muted())
                                .child("No matching files in this workspace."),
                        )
                    })
                    .children(rows),
            )
            .into_any_element()
    }

    /// Floating Go-to-Symbol modal (`Ctrl+Shift+O` document outline / `Ctrl+T` workspace symbols).
    pub(crate) fn symbol_picker_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.symbol_picker_open {
            return div().into_any_element();
        }
        let query = self.symbol_picker_query.read(cx).value().to_string();
        let workspace_root = std::path::PathBuf::from(self.workspace_path());
        let matches = crate::lsp::filter_symbols(&self.symbol_items, &query, 24);
        let selected = if matches.is_empty() {
            0
        } else {
            self.modal_selected_index.min(matches.len() - 1)
        };
        let rows: Vec<AnyElement> = matches
            .into_iter()
            .enumerate()
            .map(|(ix, sym)| {
                let path = sym.path.clone();
                let line = sym.line;
                let col = sym.column;
                let rel = path
                    .strip_prefix(&workspace_root)
                    .map(|p| p.display().to_string().replace('\\', "/"))
                    .unwrap_or_else(|_| {
                        path.file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("")
                            .to_owned()
                    });
                let kind_color = match sym.kind {
                    "fn" | "method" | "ctor" => c::accent(),
                    "struct" | "class" | "enum" | "iface" | "type" => c::yellow(),
                    "mod" | "ns" | "pkg" => c::purple(),
                    "const" | "prop" | "field" => c::green(),
                    _ => c::text_muted(),
                };
                h_flex()
                    .id(("symbol-row", ix))
                    .gap_2()
                    .px_2p5()
                    .py_1p5()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|s| s.bg(c::element_hover()))
                    .when(ix == selected, |d| d.bg(c::element_selected()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.close_symbol_picker(window, cx);
                        this.open_in_editor(path.clone(), Some(line), Some(col), window, cx);
                    }))
                    .child(
                        div()
                            .w(px(46.))
                            .flex_none()
                            .text_xs()
                            .font_semibold()
                            .text_color(kind_color)
                            .child(sym.kind),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(c::text())
                            .truncate()
                            .child(sym.name.clone()),
                    )
                    .when_some(sym.container.clone(), |d, container| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(c::text_placeholder())
                                .truncate()
                                .child(container),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(c::text_placeholder())
                            .child(format!("{rel}:{line}")),
                    )
                    .into_any_element()
            })
            .collect();

        let mode_btn = |id: &'static str, label: &'static str, active: bool| {
            h_flex()
                .id(id)
                .px_2()
                .h(px(22.))
                .rounded_sm()
                .text_xs()
                .cursor_pointer()
                .when(active, |d| {
                    d.bg(c::element_selected())
                        .text_color(c::text())
                        .font_medium()
                })
                .when(!active, |d| {
                    d.text_color(c::text_muted())
                        .hover(|s| s.bg(c::element_hover()).text_color(c::text()))
                })
                .child(label)
        };

        div()
            .absolute()
            .top(px(46.))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .px_6()
            .child(
                v_flex()
                    .w(px(620.))
                    .max_w_full()
                    .rounded_lg()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::surface())
                    .shadow_lg()
                    .occlude()
                    .p_2()
                    .gap_1p5()
                    .child(
                        h_flex()
                            .gap_2()
                            .px_1()
                            .child(
                                mode_btn(
                                    "sym-mode-doc",
                                    "File Outline (Ctrl+Shift+O)",
                                    self.symbol_picker_mode == SymbolMode::Document,
                                )
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_symbol_picker(SymbolMode::Document, window, cx);
                                })),
                            )
                            .child(
                                mode_btn(
                                    "sym-mode-ws",
                                    "Workspace Symbols (Ctrl+T)",
                                    self.symbol_picker_mode == SymbolMode::Workspace,
                                )
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_symbol_picker(SymbolMode::Workspace, window, cx);
                                })),
                            )
                            .child(div().flex_1())
                            .child(
                                Button::new("symbol-picker-close")
                                    .ghost()
                                    .xsmall()
                                    .icon(KitIcon::X)
                                    .tooltip("Close")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_symbol_picker(window, cx);
                                    })),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .border_1()
                            .border_color(c::border_strong())
                            .bg(c::bg())
                            .child(Icon::new(IconName::Search).small().text_color(c::accent()))
                            .child(
                                div().flex_1().child(
                                    Textarea::new(&self.symbol_picker_query)
                                        .appearance(false)
                                        .bordered(false),
                                ),
                            ),
                    )
                    .when(self.symbol_loading && rows.is_empty(), |d| {
                        d.child(
                            div()
                                .px_2()
                                .py_2()
                                .text_xs()
                                .text_color(c::text_muted())
                                .child("Querying language server symbols…"),
                        )
                    })
                    .when(!self.symbol_loading && rows.is_empty(), |d| {
                        d.child(
                            div()
                                .px_2()
                                .py_2()
                                .text_xs()
                                .text_color(c::text_muted())
                                .child("No matching symbols (make sure a language server is active for this file)."),
                        )
                    })
                    .child(
                        v_flex()
                            .id("symbol-picker-scroll")
                            .max_h(px(360.))
                            .overflow_y_scroll()
                            .gap_0p5()
                            .children(rows),
                    ),
            )
            .into_any_element()
    }

    /// Floating Git Branch Switcher & New Branch popover triggered by the title-bar branch chip.
    pub(crate) fn branch_menu_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.branch_menu_open {
            return div().into_any_element();
        }
        let rows: Vec<AnyElement> = self
            .branches
            .iter()
            .enumerate()
            .map(|(ix, br)| {
                let name = br.name.clone();
                let current = br.is_current;
                h_flex()
                    .id(("branch-row", ix))
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .rounded_md()
                    .cursor_pointer()
                    .when(current, |d| d.bg(c::element_selected()))
                    .when(!current, |d| d.hover(|s| s.bg(c::element_hover())))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if !current {
                            this.checkout_git_branch(name.clone(), window, cx);
                        } else {
                            this.close_branch_menu(window, cx);
                        }
                    }))
                    .child(
                        Icon::new(if current {
                            IconName::Check
                        } else {
                            IconName::Github
                        })
                        .xsmall()
                        .text_color(if current {
                            c::accent()
                        } else {
                            c::text_placeholder()
                        }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_sm()
                            .text_color(c::text())
                            .child(br.name.clone()),
                    )
                    .when_some(br.upstream.clone(), |d, up| {
                        d.child(div().text_xs().text_color(c::text_placeholder()).child(up))
                    })
                    .into_any_element()
            })
            .collect();

        div()
            .absolute()
            .top(px(38.))
            .left(px(160.))
            .child(
                v_flex()
                    .w(px(340.))
                    .rounded_lg()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::surface())
                    .shadow_lg()
                    .occlude()
                    .p_2()
                    .gap_1p5()
                    .child(
                        h_flex()
                            .px_1()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(c::text_muted())
                                    .child("GIT BRANCHES"),
                            )
                            .child(
                                Button::new("branch-menu-close")
                                    .ghost()
                                    .xsmall()
                                    .icon(KitIcon::X)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_branch_menu(window, cx);
                                    })),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_1p5()
                            .child(
                                div()
                                    .flex_1()
                                    .rounded_md()
                                    .border_1()
                                    .border_color(c::border_strong())
                                    .bg(c::bg())
                                    .px_1p5()
                                    .child(
                                        Textarea::new(&self.branch_input)
                                            .appearance(false)
                                            .bordered(false),
                                    ),
                            )
                            .child(
                                Button::new("branch-create-btn")
                                    .primary()
                                    .xsmall()
                                    .icon(IconName::Plus)
                                    .label("New")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.create_new_branch(window, cx);
                                    })),
                            ),
                    )
                    .when_some(self.branch_error.clone(), |d, err| {
                        d.child(div().px_1().text_xs().text_color(c::red()).child(err))
                    })
                    .child(div().h(px(1.)).bg(c::border()))
                    .child(
                        v_flex()
                            .id("branch-menu-scroll")
                            .max_h(px(280.))
                            .overflow_y_scroll()
                            .gap_0p5()
                            .when(rows.is_empty(), |d| {
                                d.child(
                                    div()
                                        .px_2()
                                        .py_2()
                                        .text_xs()
                                        .text_color(c::text_muted())
                                        .child("No local branches found."),
                                )
                            })
                            .children(rows),
                    ),
            )
            .into_any_element()
    }

    /// Floating Gojo Roblox Studio sync popover (`gojo --pull` / `gojo --push`).
    pub(crate) fn gojo_menu_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.gojo_menu_open {
            return div().into_any_element();
        }
        use crate::toolchains::GojoAction;
        let actions = [
            (
                "gojo-pull",
                IconName::ArrowDown,
                GojoAction::Pull,
                "Pull Studio scripts into place.json / src/",
            ),
            (
                "gojo-push",
                IconName::ArrowUp,
                GojoAction::Push,
                "Save open files and push local Luau scripts to Studio",
            ),
            (
                "gojo-dry-run",
                IconName::Eye,
                GojoAction::PushDryRun,
                "Preview push targets without modifying Studio",
            ),
            (
                "gojo-push-create",
                IconName::Plus,
                GojoAction::PushCreate,
                "Push local scripts and create missing ones in Studio",
            ),
        ];

        div()
            .absolute()
            .top(px(38.))
            .left(px(250.))
            .child(
                v_flex()
                    .w(px(340.))
                    .rounded_lg()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::surface())
                    .shadow_lg()
                    .occlude()
                    .p_2()
                    .gap_1()
                    .child(
                        h_flex()
                            .px_1()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(c::accent())
                                    .child("GOJO · ROBLOX STUDIO SYNC"),
                            )
                            .child(
                                Button::new("gojo-menu-close")
                                    .ghost()
                                    .xsmall()
                                    .icon(KitIcon::X)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.gojo_menu_open = false;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .children(actions.into_iter().map(|(id, icon, action, desc)| {
                        h_flex()
                            .id(id)
                            .gap_2()
                            .px_2()
                            .py_1p5()
                            .rounded_md()
                            .cursor_pointer()
                            .hover(|s| s.bg(c::element_hover()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.run_gojo_action(action, cx);
                            }))
                            .child(Icon::new(icon).xsmall().text_color(c::accent()))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div().text_sm().text_color(c::text()).child(action.label()),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(c::text_placeholder())
                                            .truncate()
                                            .child(desc),
                                    ),
                            )
                    }))
                    .when(self.gojo_busy, |d| {
                        d.child(
                            div()
                                .px_2()
                                .py_1()
                                .text_xs()
                                .text_color(c::accent())
                                .child("Running Gojo sync…"),
                        )
                    })
                    .when_some(self.gojo_notice.clone(), |d, (msg, is_err)| {
                        d.child(
                            div()
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .bg(c::bg())
                                .border_1()
                                .border_color(if is_err { c::red() } else { c::green() })
                                .text_xs()
                                .text_color(if is_err { c::red() } else { c::green() })
                                .child(msg),
                        )
                    }),
            )
            .into_any_element()
    }

    /// Floating Inline AI Edit prompt (`Ctrl+K`) anchored over the active editor.
    pub(crate) fn inline_edit_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.inline_edit_open {
            return div().into_any_element();
        }
        let target_label = self
            .inline_edit_target
            .as_ref()
            .map(|t| t.display_ref.clone())
            .unwrap_or_else(|| "Active file".into());
        let preview_snippet = self
            .inline_edit_target
            .as_ref()
            .and_then(|t| t.selected_code.as_deref())
            .map(|code| {
                let lines: Vec<&str> = code.lines().take(4).collect();
                let mut joined = lines.join("\n");
                if code.lines().count() > 4 {
                    joined.push_str("\n…");
                }
                joined
            });
        let provider_hint = format!(
            "{} · {}",
            self.active_provider().label(),
            self.model_label()
        );

        div()
            .absolute()
            .top(px(46.))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .px_6()
            .child(
                v_flex()
                    .w(px(640.))
                    .max_w_full()
                    .rounded_lg()
                    .border_1()
                    .border_color(c::accent())
                    .bg(c::surface())
                    .shadow_lg()
                    .p_2p5()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(Icon::new(IconName::Bot).small().text_color(c::accent()))
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(c::text())
                                    .child("INLINE AI EDIT (Ctrl+K)"),
                            )
                            .child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_sm()
                                    .bg(c::element())
                                    .text_xs()
                                    .text_color(c::accent())
                                    .truncate()
                                    .child(target_label),
                            )
                            .child(div().flex_1())
                            .child(
                                Button::new("inline-edit-close")
                                    .ghost()
                                    .xsmall()
                                    .icon(KitIcon::X)
                                    .tooltip("Close")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_inline_edit(window, cx);
                                    })),
                            ),
                    )
                    .when_some(preview_snippet, |d, snippet| {
                        d.child(
                            div()
                                .px_2()
                                .py_1p5()
                                .rounded_md()
                                .bg(c::editor_dark())
                                .border_1()
                                .border_color(c::border())
                                .font_family(crate::MONO)
                                .text_xs()
                                .text_color(c::text_muted())
                                .child(snippet),
                        )
                    })
                    .child(
                        div()
                            .rounded_md()
                            .border_1()
                            .border_color(c::border_strong())
                            .bg(c::bg())
                            .px_2()
                            .py_1()
                            .child(
                                Textarea::new(&self.inline_edit_input)
                                    .appearance(false)
                                    .bordered(false),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .truncate()
                                    .text_xs()
                                    .text_color(c::text_placeholder())
                                    .child(format!("Sending via {provider_hint}")),
                            )
                            .child(
                                Button::new("inline-edit-cancel")
                                    .ghost()
                                    .xsmall()
                                    .label("Cancel")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_inline_edit(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("inline-edit-submit")
                                    .primary()
                                    .xsmall()
                                    .icon(IconName::Bot)
                                    .label("Apply with Agent")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.submit_inline_edit(window, cx);
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// Floating Go-to-Line modal (`Ctrl+G`) supporting `line` and `line:col`.
    pub(crate) fn goto_line_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.goto_line_open {
            return div().into_any_element();
        }
        let max_lines = self.active_editor().read(cx).active_line_count(cx);
        let hint = match max_lines {
            Some(total) => format!("Type line or line:col (1–{total}) — Enter jumps, Esc cancels"),
            None => "Open a file to jump to a line.".into(),
        };
        div()
            .absolute()
            .top(px(46.))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .px_6()
            .child(
                v_flex()
                    .w(px(420.))
                    .max_w_full()
                    .rounded_lg()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::surface())
                    .shadow_lg()
                    .occlude()
                    .p_2()
                    .gap_1p5()
                    .child(
                        h_flex()
                            .gap_2()
                            .px_1()
                            .child(
                                div()
                                    .flex_1()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(c::text_muted())
                                    .child("GO TO LINE (Ctrl+G)"),
                            )
                            .child(
                                Button::new("goto-line-close")
                                    .ghost()
                                    .xsmall()
                                    .icon(KitIcon::X)
                                    .tooltip("Close (Esc)")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_goto_line(window, cx);
                                    })),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .border_1()
                            .border_color(c::border_strong())
                            .bg(c::bg())
                            .child(
                                div().flex_1().child(
                                    Textarea::new(&self.goto_line_query)
                                        .appearance(false)
                                        .bordered(false),
                                ),
                            )
                            .child(
                                Button::new("goto-line-go")
                                    .primary()
                                    .xsmall()
                                    .label("Go")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.submit_goto_line(window, cx);
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .px_1()
                            .text_xs()
                            .text_color(c::text_placeholder())
                            .child(hint),
                    ),
            )
            .into_any_element()
    }

    /// Floating Recent Workspaces switcher popover triggered by the title-bar
    /// project chip or `Ctrl+Alt+O`.
    pub(crate) fn workspace_menu_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.workspace_menu_open {
            return div().into_any_element();
        }
        let current = self.workspace_path();
        let rows: Vec<AnyElement> = self
            .recent_workspaces
            .iter()
            .enumerate()
            .map(|(ix, ws)| {
                let is_active = ws.eq_ignore_ascii_case(&current);
                let name = folder_name(ws);
                let switch_path = ws.clone();
                let remove_path = ws.clone();
                h_flex()
                    .id(("recent-ws-row", ix))
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .rounded_md()
                    .cursor_pointer()
                    .when(is_active, |d| d.bg(c::element_selected()))
                    .when(!is_active, |d| d.hover(|s| s.bg(c::element_hover())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.switch_workspace_to(switch_path.clone(), cx);
                    }))
                    .child(
                        Icon::new(if is_active {
                            IconName::Check
                        } else {
                            IconName::Folder
                        })
                        .xsmall()
                        .text_color(if is_active {
                            c::accent()
                        } else {
                            c::text_placeholder()
                        }),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(c::text())
                                    .truncate()
                                    .child(if name.is_empty() { ws.clone() } else { name }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(c::text_placeholder())
                                    .truncate()
                                    .child(ws.clone()),
                            ),
                    )
                    .when(!is_active, |row| {
                        row.child(
                            div()
                                .id(("recent-ws-remove", ix))
                                .p_0p5()
                                .rounded_sm()
                                .text_color(c::text_placeholder())
                                .hover(|s| s.bg(c::element()).text_color(c::red()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.remove_recent_workspace(&remove_path, cx);
                                }))
                                .child(Icon::new(IconName::Close).xsmall()),
                        )
                    })
                    .into_any_element()
            })
            .collect();

        div()
            .absolute()
            .top(px(38.))
            .left(px(96.))
            .child(
                v_flex()
                    .w(px(380.))
                    .rounded_lg()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::surface())
                    .shadow_lg()
                    .occlude()
                    .p_2()
                    .gap_1p5()
                    .child(
                        h_flex()
                            .px_1()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(c::text_muted())
                                    .child("RECENT WORKSPACES (Ctrl+Alt+O)"),
                            )
                            .child(
                                Button::new("ws-menu-close")
                                    .ghost()
                                    .xsmall()
                                    .icon(KitIcon::X)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.workspace_menu_open = false;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        v_flex()
                            .id("recent-ws-scroll")
                            .max_h(px(280.))
                            .overflow_y_scroll()
                            .gap_0p5()
                            .when(rows.is_empty(), |d| {
                                d.child(
                                    div()
                                        .px_2()
                                        .py_2()
                                        .text_xs()
                                        .text_color(c::text_muted())
                                        .child("No recent workspaces yet."),
                                )
                            })
                            .children(rows),
                    )
                    .child(div().h(px(1.)).bg(c::border()))
                    .child(
                        h_flex().gap_2().child(
                            Button::new("ws-open-another")
                                .primary()
                                .xsmall()
                                .icon(IconName::FolderOpen)
                                .label("Open Another Folder…")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.workspace_menu_open = false;
                                    this.choose_workspace_folder(cx);
                                })),
                        ),
                    ),
            )
            .into_any_element()
    }

    /// Floating `Ctrl+.` LSP Quick Fix / Code Actions modal.
    pub(crate) fn quick_fix_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.quick_fix_open {
            return div().into_any_element();
        }
        let selected = if self.quick_fix_items.is_empty() {
            0
        } else {
            self.modal_selected_index
                .min(self.quick_fix_items.len() - 1)
        };
        let rows: Vec<AnyElement> = self
            .quick_fix_items
            .iter()
            .enumerate()
            .map(|(ix, item)| {
                let is_sel = ix == selected;
                h_flex()
                    .id(("quick-fix-row", ix))
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .rounded_md()
                    .cursor_pointer()
                    .when(is_sel, |d| d.bg(c::element_selected()))
                    .when(!is_sel, |d| d.hover(|s| s.bg(c::element_hover())))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.apply_quick_fix(ix, window, cx);
                    }))
                    .child(
                        div()
                            .px_1p5()
                            .py_0p5()
                            .rounded_sm()
                            .bg(c::element())
                            .text_xs()
                            .text_color(if item.is_preferred {
                                c::green()
                            } else {
                                c::accent()
                            })
                            .child(if item.is_preferred {
                                format!("★ {}", item.kind)
                            } else {
                                item.kind.clone()
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(c::text())
                            .child(item.title.clone()),
                    )
                    .into_any_element()
            })
            .collect();

        div()
            .absolute()
            .top(px(58.))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(
                v_flex()
                    .w(px(520.))
                    .max_w(px(640.))
                    .rounded_lg()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::surface())
                    .shadow_lg()
                    .occlude()
                    .p_2()
                    .gap_1p5()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(c::text_muted())
                                    .child("QUICK FIX & CODE ACTIONS (Ctrl+.) · Up/Down, Enter"),
                            )
                            .child(
                                Button::new("quick-fix-close")
                                    .ghost()
                                    .xsmall()
                                    .icon(KitIcon::X)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.quick_fix_open = false;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .when(self.quick_fix_loading, |d| {
                        d.child(
                            div()
                                .px_2()
                                .py_2()
                                .text_xs()
                                .text_color(c::text_muted())
                                .child("Querying language server code actions…"),
                        )
                    })
                    .when(!self.quick_fix_loading && rows.is_empty(), |d| {
                        d.child(
                            div()
                                .px_2()
                                .py_2()
                                .text_xs()
                                .text_color(c::text_muted())
                                .child("No quick fixes or refactorings available at cursor."),
                        )
                    })
                    .child(
                        v_flex()
                            .id("quick-fix-scroll")
                            .max_h(px(300.))
                            .overflow_y_scroll()
                            .gap_0p5()
                            .children(rows),
                    ),
            )
            .into_any_element()
    }
}
