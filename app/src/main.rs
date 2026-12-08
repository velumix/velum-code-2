#![windows_subsystem = "windows"]
//! Velum desktop shell prototype on GPUI, styled after Zed's One Dark.
mod backend;
mod checkpoints;
mod diff_view;
mod editor;
mod explorer;
mod extensions;
mod languages;
mod lsp;
mod palette;
mod panels;
mod preview;
mod sample;
mod search;
mod terminal;
mod toolchains;
mod transcript;
mod tray;
mod updater;
mod watcher;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use backend::{
    AgentEvent, Answer, BotProfile, BotsView, Catalog, Decision, Event as BackendEvent,
    KanbanBoard, MemoryView, PluginInstalled, PluginPreview, Provider, ProviderInfo, Request,
    RunOptions, Snapshot, Summary, Update,
};
use diff_view::{DiffPanel, DiffPanelEvent};
use editor::{EditorEvent, EditorPane};
use explorer::{ExplorerEvent, FileExplorer, IndexedFile, OutlineSymbol};
use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{InputEvent, Textarea, TextareaState},
    resizable::{h_resizable, resizable_panel, v_resizable},
    text::{TextView, TextViewStyle},
    v_flex, ActiveTheme as _, Icon, IconName, Root, Sizable as _, StyledExt as _, Theme,
    ThemeConfig, ThemeMode, TitleBar,
};
use gpui_kit_assets::IconName as KitIcon;
use palette as c;
use preview::{PreviewEvent, PreviewPane};
use sample::{Entry, Thread, ToolState};
use search::{SearchEvent, SearchPanel};
use terminal::{TerminalDock, TerminalEvent};
use transcript::{Transcript, TranscriptEvent};

actions!(
    velum,
    [
        ToggleTerminal,
        NewTerminalTab,
        ToggleSidebar,
        ToggleAgentDock,
        QuickOpenFile,
        GoToLine,
        SwitchWorkspace,
        GoToDocumentSymbol,
        GoToWorkspaceSymbol,
        WorkspaceSearch,
        WorkspaceReplace,
        OpenDiffView,
        TogglePreview,
        ToggleSplitEditor,
        ToggleSoftWrap,
        SendSelectionToAgent,
        OpenInlineEdit,
        ZoomIn,
        ZoomOut,
        ZoomReset,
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
        SaveFile,
        SaveAllFiles,
        CloseEditorTab,
        NextEditorTab,
        PrevEditorTab,
        OpenCommandPalette,
        OpenExtensions,
    ]
);

const MONO: &str = "Cascadia Mono";
pub(crate) const CONTENT_WIDTH: f32 = 780.;

/// A thread title from the first prompt line, like Zed's agent panel.
fn title_from(prompt: &str) -> String {
    let line = prompt.lines().next().unwrap_or_default().trim();
    match line.char_indices().nth(48) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line.to_owned(),
    }
}

/// The last `n` lines of tool output, for the card's preview.
fn tail_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.trim_end().lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// What the center column shows: the code editor, full-width agent chat, or
/// one of the panels reachable from the sidebar footer.
#[derive(Clone, Copy, PartialEq)]
enum ViewKind {
    Editor,
    Diff,
    Chat,
    Kanban,
    Bots,
    Memory,
    Extensions,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExtensionsTab {
    BrowseZed,
    BrowseOpenVsx,
    Installed,
    VelumPlugins,
}

/// What the left dock displays above the workspace footer links.
#[derive(Clone, Copy, PartialEq)]
enum SidebarMode {
    Files,
    Search,
    Threads,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditorGroup {
    Primary,
    Secondary,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SymbolMode {
    Document,
    Workspace,
}

/// A surfaced notice, kept for the notifications panel.
struct Notification {
    tab: Option<String>,
    text: String,
    error: bool,
}

struct Workspace {
    threads: Vec<Thread>,
    active: usize,
    sidebar_open: bool,
    sidebar_mode: SidebarMode,
    agent_dock_open: bool,
    view: ViewKind,
    /// User-chosen workspace folder override (persisted in `settings.gpui`).
    workspace_override: Option<String>,
    /// Shared workspace LSP manager feeding both editor panes.
    lsp: Arc<lsp::LspManager>,
    /// Primary multi-tab syntax-highlighted code editor.
    editor: Entity<EditorPane>,
    /// Secondary side-by-side split code editor (`Ctrl+\`).
    editor_split: Entity<EditorPane>,
    editor_split_open: bool,
    focused_editor: EditorGroup,
    format_on_save: bool,
    soft_wrap: bool,
    editor_font_size: f32,
    /// Antigravity-style split preview pane (images, SVG, live Markdown, WebView2).
    preview: Entity<PreviewPane>,
    preview_open: bool,
    /// Git diff & Source Control panel.
    diff_panel: Entity<DiffPanel>,
    /// Workspace project file tree for the left dock.
    explorer: Entity<FileExplorer>,
    /// Workspace-wide search panel (`Ctrl+Shift+F`) for the left dock.
    search_panel: Entity<SearchPanel>,
    /// Live LSP diagnostic counts for the status bar.
    lsp_errors: usize,
    lsp_warnings: usize,
    _lsp_diag_pump: Task<()>,
    /// Quick Open (`Ctrl+P`) state and indexed workspace file list.
    quick_open_open: bool,
    quick_open_query: Entity<TextareaState>,
    quick_open_loading: bool,
    workspace_files: Vec<IndexedFile>,
    /// Go-to-Symbol (`Ctrl+Shift+O` / `Ctrl+T`) overlay state.
    symbol_picker_open: bool,
    symbol_picker_mode: SymbolMode,
    symbol_picker_query: Entity<TextareaState>,
    symbol_items: Vec<lsp::SymbolItem>,
    symbol_loading: bool,
    /// Active UI & syntax theme (persisted under `settings.gpui.theme`).
    theme: palette::AppTheme,
    /// Optional installed extension theme ID (`ext_id::theme_name`) overriding `theme`.
    custom_theme_id: Option<String>,
    /// Optional active icon theme ID (`ext_id::icon::name`) for Explorer, Tabs, and Quick Open.
    icon_theme_id: Option<String>,
    /// Installed Zed & VS Code (Open VSX) extensions persisted under AppData.
    installed_extensions: Vec<extensions::InstalledExtension>,
    extensions_tab: ExtensionsTab,
    extensions_query: Entity<TextareaState>,
    extensions_results: Vec<extensions::MarketplaceItem>,
    extensions_loading: bool,
    extensions_loaded_once: bool,
    extensions_installing: HashSet<String>,
    extensions_notice: Option<(String, bool)>,
    /// Velum command plugins (`velum-plugin.json`) managed by the backend.
    velum_plugins: Vec<PluginInstalled>,
    plugin_repo_input: Entity<TextareaState>,
    plugin_preview: Option<PluginPreview>,
    plugin_busy: bool,
    /// Git branch switcher popover state.
    branch_menu_open: bool,
    branches: Vec<diff_view::GitBranch>,
    branch_input: Entity<TextareaState>,
    branch_error: Option<String>,
    /// Auto-detected workspace language toolchains / LSP servers.
    toolchains: Vec<toolchains::ToolchainStatus>,
    toolchain_installing: HashSet<String>,
    toolchain_notice: Option<(String, bool)>,
    toolchain_banner_dismissed: HashSet<String>,
    /// Native Gojo Roblox Studio sync state (`place.json` / `gojo.exe`).
    gojo_installed: bool,
    gojo_menu_open: bool,
    gojo_busy: bool,
    gojo_notice: Option<(String, bool)>,
    /// Cached open tab paths persisted per workspace in `settings.gpui`.
    saved_primary_tabs: Vec<String>,
    saved_split_tabs: Vec<String>,
    /// Floating `Ctrl+K` Inline AI Edit prompt & quick-diff banner state.
    inline_edit_open: bool,
    inline_edit_input: Entity<TextareaState>,
    inline_edit_target: Option<editor::InlineEditTarget>,
    inline_edit_pending_ref: Option<String>,
    inline_edit_diff_ready: Option<String>,
    /// Floating `Ctrl+G` Go-to-Line modal state.
    goto_line_open: bool,
    goto_line_query: Entity<TextareaState>,
    /// Keyboard selection cursor shared across Quick Open, Symbol Picker, and Command Palette.
    modal_selected_index: usize,
    /// MRU recent workspace folders persisted under `settings.gpui.recent_workspaces`.
    recent_workspaces: Vec<String>,
    workspace_menu_open: bool,
    /// Debounced OS filesystem watcher for the active workspace.
    fs_tx: futures::channel::mpsc::UnboundedSender<()>,
    fs_watcher: Option<watcher::WorkspaceWatcher>,
    _fs_watcher_pump: Task<()>,
    /// GitHub Releases auto-updater state and startup preference.
    auto_check_updates: bool,
    update_state: updater::UpdateState,
    /// Pre-turn file checkpoints for one-click agent rollback.
    checkpoints: checkpoints::CheckpointStore,
    checkpoint_banner_dismissed: bool,
    /// Floating `Ctrl+.` LSP Quick Fix / Code Actions modal state.
    quick_fix_open: bool,
    quick_fix_loading: bool,
    quick_fix_items: Vec<lsp::QuickFixItem>,
    transcript: Entity<Transcript>,
    composer: Entity<TextareaState>,
    backend: Backend,
    /// Auto-approve tool calls instead of asking.
    yolo: bool,
    /// Provider and model choices for new conversations in this shell.
    provider: Provider,
    options: RunOptions,
    /// Model catalogs by provider, loaded on demand; discovery is slow.
    catalogs: HashMap<Provider, Catalog>,
    catalog_loading: HashSet<Provider>,
    /// Every provider with its CLI presence, once the scan lands.
    provider_list: Option<Vec<ProviderInfo>>,
    model_menu: bool,
    provider_menu: bool,
    reasoning_menu: bool,
    /// Saved conversations from earlier sessions.
    history: Vec<Summary>,
    /// Kanban board for the active workspace, once loaded.
    board: Option<KanbanBoard>,
    /// Bot profiles, once loaded.
    bots_view: Option<BotsView>,
    /// Memory vault contents for the active workspace, once loaded.
    memory_view: Option<MemoryView>,
    /// The last panel load/action failure, shown in the open panel.
    panel_error: Option<String>,
    /// A bot chosen in the Bots panel, consumed by the next new thread.
    pending_bot: Option<BotProfile>,
    /// Text inputs owned by the panels and overlays.
    card_title: Entity<TextareaState>,
    memory_query: Entity<TextareaState>,
    memory_title: Entity<TextareaState>,
    memory_body: Entity<TextareaState>,
    palette_query: Entity<TextareaState>,
    selected_note: Option<String>,
    /// File/folder paths attached to the next message.
    pending_context: Vec<String>,
    notifications: Vec<Notification>,
    palette_open: bool,
    notifications_open: bool,
    more_menu: bool,
    /// Current git branch of the active workspace, if it is a repository.
    branch: String,
    /// Multi-tab docked terminal, kept running while hidden (as in Zed).
    terminal: Option<Entity<TerminalDock>>,
    terminal_open: bool,
    _terminal_events: Option<Subscription>,
    /// The shell window, for restoring it from the tray.
    window_handle: AnyWindowHandle,
    /// Kept alive so the tray icon lives as long as the app.
    _tray: Option<tray::Tray>,
    _subscriptions: Vec<Subscription>,
}

enum Backend {
    Starting,
    Ready {
        app: backend::AppHandle,
        sessions: usize,
    },
    Failed(String),
}

impl Workspace {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let transcript = cx.new(|cx| Transcript::new(Vec::new(), cx));
        let transcript_events = cx.subscribe_in(
            &transcript,
            window,
            |this, _, event: &TranscriptEvent, window, cx| match event {
                TranscriptEvent::OpenFile(raw) => {
                    let candidate = PathBuf::from(raw);
                    let path = if candidate.is_absolute() {
                        candidate
                    } else {
                        PathBuf::from(this.workspace_path()).join(candidate)
                    };
                    if path.exists() {
                        this.open_in_editor(path, None, None, window, cx);
                    }
                }
                TranscriptEvent::OpenDiff => {
                    this.show_view(ViewKind::Diff, cx);
                }
            },
        );
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 10)
                .placeholder("Message the Velum agent — @ to add context, / for commands")
        });
        // Enter sends, Shift+Enter keeps the newline.
        let send_on_enter = cx.subscribe_in(
            &composer,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    this.send(window, cx);
                }
            },
        );

        // Inputs owned by the Kanban/Memory panels and the command palette.
        let input = |placeholder: &str, max, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(1, max)
                    .placeholder(placeholder.to_owned())
            })
        };
        let card_title = input("New card title — Enter adds it to Backlog", 3, window, cx);
        let card_on_enter = cx.subscribe_in(
            &card_title,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    this.kanban_add(window, cx);
                }
            },
        );
        let memory_query = input("Search memory — Enter searches", 3, window, cx);
        let memory_on_enter = cx.subscribe_in(
            &memory_query,
            window,
            |this, _, event: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    this.load_memory(cx);
                }
            },
        );
        let memory_title = input("New note title", 3, window, cx);
        let memory_body = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 8)
                .placeholder("New note body (Markdown)")
        });
        let palette_query = input(
            "Type a command, thread or saved conversation…",
            3,
            window,
            cx,
        );
        let palette_events = cx.subscribe_in(
            &palette_query,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.modal_selected_index = 0;
                    cx.notify();
                }
                InputEvent::PressEnter { shift: false, .. } => {
                    this.palette_run_selected(window, cx)
                }
                _ => {}
            },
        );
        let quick_open_query = input(
            "Type a filename or path to open — Up/Down selects, Enter opens",
            1,
            window,
            cx,
        );
        let quick_open_events = cx.subscribe_in(
            &quick_open_query,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.modal_selected_index = 0;
                    cx.notify();
                }
                InputEvent::PressEnter { shift: false, .. } => {
                    this.quick_open_run_selected(window, cx)
                }
                _ => {}
            },
        );
        let symbol_picker_query = input(
            "Type a symbol name — Up/Down selects, Enter jumps",
            1,
            window,
            cx,
        );
        let symbol_picker_events = cx.subscribe_in(
            &symbol_picker_query,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.modal_selected_index = 0;
                    if this.symbol_picker_mode == SymbolMode::Workspace {
                        this.query_symbols(cx);
                    } else {
                        cx.notify();
                    }
                }
                InputEvent::PressEnter { shift: false, .. } => {
                    this.symbol_picker_run_selected(window, cx);
                }
                _ => {}
            },
        );
        let branch_input = input("New branch name — Enter creates", 1, window, cx);
        let branch_input_events = cx.subscribe_in(
            &branch_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    this.create_new_branch(window, cx);
                }
            },
        );
        let inline_edit_input = input(
            "Describe the edit for this code — Enter sends to Velum Agent",
            4,
            window,
            cx,
        );
        let inline_edit_events = cx.subscribe_in(
            &inline_edit_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    this.submit_inline_edit(window, cx);
                }
            },
        );
        let goto_line_query = input("line or line:col (e.g. 42:10)", 1, window, cx);
        let goto_line_events = cx.subscribe_in(
            &goto_line_query,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    this.submit_goto_line(window, cx);
                }
            },
        );
        let extensions_query = input(
            "Search Zed or VS Code extensions (e.g. dracula, gruvbox, nord, python)…",
            1,
            window,
            cx,
        );
        let extensions_query_events = cx.subscribe_in(
            &extensions_query,
            window,
            |this, _, event: &InputEvent, _window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    let q = this.extensions_query.read(cx).value().to_string();
                    this.search_extensions(q, cx);
                }
            },
        );
        let plugin_repo_input = input(
            "GitHub repo (e.g. velumix/velum-plugin-project-tools) — Enter previews",
            1,
            window,
            cx,
        );
        let plugin_repo_events = cx.subscribe_in(
            &plugin_repo_input,
            window,
            |this, _, event: &InputEvent, _window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    this.preview_velum_plugin(cx);
                }
            },
        );
        let installed_extensions = extensions::load_installed();
        extensions::sync_language_associations(&installed_extensions);

        let initial_workspace = std::env::var("VELUM_WORKSPACE")
            .ok()
            .filter(|p| !p.is_empty() && std::path::Path::new(p).is_dir())
            .or_else(|| {
                std::env::current_dir()
                    .ok()
                    .map(|p| p.display().to_string())
            })
            .or_else(|| std::env::var("USERPROFILE").ok())
            .unwrap_or_else(|| ".".into());

        let (lsp_manager, mut diag_rx) = lsp::LspManager::new(PathBuf::from(&initial_workspace));
        let (fs_tx, mut fs_rx) = futures::channel::mpsc::unbounded::<()>();
        let fs_watcher = Some(watcher::WorkspaceWatcher::start(
            PathBuf::from(&initial_workspace),
            fs_tx.clone(),
        ));
        let fs_watcher_pump = cx.spawn(async move |this, cx| {
            while futures::StreamExt::next(&mut fs_rx).await.is_some() {
                if this
                    .update(cx, |this, cx| this.sync_disk_changes(None, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        let lsp_diag_pump = cx.spawn(async move |this, cx| {
            while let Some(update) = futures::StreamExt::next(&mut diag_rx).await {
                let alive = this.update(cx, |this, cx| {
                    let path = update.path;
                    let diags = update.diagnostics;
                    this.editor.update(cx, |e, cx| {
                        e.apply_diagnostics(path.clone(), diags.clone(), cx)
                    });
                    this.editor_split
                        .update(cx, |e, cx| e.apply_diagnostics(path, diags, cx));
                });
                if alive.is_err() {
                    break;
                }
            }
        });

        let editor = cx.new(|cx| {
            EditorPane::new(
                initial_workspace.clone(),
                lsp_manager.clone(),
                false,
                window,
                cx,
            )
        });
        let editor_split = cx.new(|cx| {
            EditorPane::new(
                initial_workspace.clone(),
                lsp_manager.clone(),
                true,
                window,
                cx,
            )
        });
        let editor_events = cx.subscribe_in(
            &editor,
            window,
            |this, _, event: &EditorEvent, window, cx| {
                this.handle_editor_event(EditorGroup::Primary, event, window, cx);
            },
        );
        let editor_split_events = cx.subscribe_in(
            &editor_split,
            window,
            |this, _, event: &EditorEvent, window, cx| {
                this.handle_editor_event(EditorGroup::Secondary, event, window, cx);
            },
        );

        let diff_panel = cx.new(|cx| DiffPanel::new(initial_workspace.clone(), window, cx));
        let preview = cx.new(|cx| PreviewPane::new(window, cx));
        let preview_events =
            cx.subscribe(&preview, |this, _, event: &PreviewEvent, cx| match event {
                PreviewEvent::Close => {
                    this.preview_open = false;
                    this.preview.update(cx, |p, cx| p.set_obscured(true, cx));
                    cx.notify();
                }
                PreviewEvent::OpenExternal(target) => {
                    if let Some(app) = this.app_handle() {
                        let _ = backend::open_path(&app, target);
                    }
                }
            });
        let diff_events = cx.subscribe_in(
            &diff_panel,
            window,
            |this, _, event: &DiffPanelEvent, window, cx| match event {
                DiffPanelEvent::OpenFile(path) => {
                    this.open_in_editor(path.clone(), None, None, window, cx);
                }
                DiffPanelEvent::Committed => {
                    this.load_branch(cx);
                    this.explorer.update(cx, |e, cx| e.refresh(cx));
                }
            },
        );

        let search_panel = cx.new(|cx| SearchPanel::new(initial_workspace.clone(), window, cx));
        let search_events = cx.subscribe_in(
            &search_panel,
            window,
            |this, _, event: &SearchEvent, window, cx| match event {
                SearchEvent::OpenLocation { path, row, column } => {
                    this.open_in_editor(path.clone(), Some(*row), Some(*column), window, cx);
                }
                SearchEvent::FilesReplaced(paths) => {
                    for path in paths {
                        this.editor
                            .update(cx, |e, cx| e.sync_external_save(path, window, cx));
                        this.editor_split
                            .update(cx, |e, cx| e.sync_external_save(path, window, cx));
                    }
                    this.diff_panel.update(cx, |d, cx| d.refresh(cx));
                }
            },
        );

        let explorer =
            cx.new(|cx| FileExplorer::new(PathBuf::from(&initial_workspace), window, cx));
        let explorer_events = cx.subscribe_in(
            &explorer,
            window,
            |this, _, event: &ExplorerEvent, window, cx| match event {
                ExplorerEvent::OpenFile(path) => {
                    this.open_in_editor(path.clone(), None, None, window, cx);
                }
                ExplorerEvent::OpenToSide(path) => {
                    this.open_to_side(path.clone(), EditorGroup::Primary, window, cx);
                }
                ExplorerEvent::AttachToAgent(path) => {
                    let s = path.display().to_string();
                    if !this.pending_context.contains(&s) {
                        this.pending_context.push(s);
                    }
                    if this.view != ViewKind::Chat {
                        this.agent_dock_open = true;
                    }
                    cx.notify();
                }
                ExplorerEvent::OpenQuickFile => this.open_quick_file(window, cx),
                ExplorerEvent::FilesChanged => this.refresh_file_index(cx),
                ExplorerEvent::JumpTo { path, line, column } => {
                    this.open_in_editor(path.clone(), Some(*line), Some(*column), window, cx);
                }
                ExplorerEvent::PathRenamed { from, to } => {
                    this.handle_path_renamed(from, to, window, cx);
                }
                ExplorerEvent::PathDeleted(path) => {
                    this.close_editor_paths(path, window, cx);
                    this.refresh_outline(cx);
                }
            },
        );

        // The tray icon runs a Win32 message loop on its own thread; its menu
        // clicks arrive here as commands.
        let (tray_tx, mut tray_rx) = futures::channel::mpsc::unbounded();
        let tray = tray::spawn(tray_tx);
        let tray_active = tray.as_ref().is_some_and(tray::Tray::is_active);
        window.on_window_should_close(cx, move |_window, _cx| {
            if tray_active {
                // Closing hides the window; the tray icon brings it back.
                tray::hide_main_window();
                false
            } else {
                true
            }
        });
        cx.spawn(async move |this, cx| {
            while let Some(command) = futures::StreamExt::next(&mut tray_rx).await {
                if this
                    .update(cx, |this, cx| this.tray_command(command, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        // Provider discovery scans PATH for nine CLIs; keep it off the UI thread.
        let (providers_tx, providers_rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = providers_tx.send(backend::providers());
        });
        cx.spawn(async move |this, cx| {
            let Ok(list) = providers_rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.provider_list = Some(list);
                this.preload_installed_providers(cx);
                cx.notify();
            });
        })
        .detach();

        let (ready, mut events) = backend::start();
        cx.spawn(async move |this, cx| {
            let Ok(app) = ready.await else {
                let _ = this.update(cx, |this, cx| {
                    this.backend =
                        Backend::Failed("The agent backend stopped during startup.".into());
                    cx.notify();
                });
                return;
            };
            if this
                .update(cx, |this, cx| this.backend_ready(app, cx))
                .is_err()
            {
                return;
            }
            let mut last_delta_flush = std::time::Instant::now()
                .checked_sub(std::time::Duration::from_millis(100))
                .unwrap_or_else(std::time::Instant::now);
            let mut pending_deltas: Vec<(String, String)> = Vec::new();
            while let Some(first) = futures::StreamExt::next(&mut events).await {
                let mut batch = vec![first];
                while batch.len() < 256 {
                    match events.try_recv() {
                        Ok(ev) => batch.push(ev),
                        Err(_) => break,
                    }
                }
                let mut immediate: Vec<CoalescedEvent> = Vec::new();
                for ev in batch {
                    match ev {
                        BackendEvent::Agent(payload) => {
                            if let Some((session, update)) = backend::decode(&payload) {
                                match update {
                                    Update::AssistantDelta(text) => {
                                        if let Some((_, buf)) =
                                            pending_deltas.iter_mut().find(|(s, _)| s == &session)
                                        {
                                            buf.push_str(&text);
                                        } else {
                                            pending_deltas.push((session, text));
                                        }
                                    }
                                    other => {
                                        for (s, buf) in pending_deltas.drain(..) {
                                            immediate.push(CoalescedEvent::Agent(
                                                s,
                                                Update::AssistantDelta(buf),
                                            ));
                                        }
                                        immediate.push(CoalescedEvent::Agent(session, other));
                                    }
                                }
                            }
                        }
                        BackendEvent::Interactions(payload) => {
                            for (s, buf) in pending_deltas.drain(..) {
                                immediate
                                    .push(CoalescedEvent::Agent(s, Update::AssistantDelta(buf)));
                            }
                            immediate.push(CoalescedEvent::Interactions(payload));
                        }
                    }
                }
                if !pending_deltas.is_empty() && immediate.is_empty() {
                    let elapsed = last_delta_flush.elapsed();
                    let min_interval = std::time::Duration::from_millis(28);
                    if elapsed < min_interval {
                        cx.background_executor().timer(min_interval - elapsed).await;
                        // Drain any extra deltas that arrived during the coalesce window.
                        for _ in 0..256 {
                            match events.try_recv() {
                                Ok(BackendEvent::Agent(payload)) => {
                                    if let Some((session, update)) = backend::decode(&payload) {
                                        match update {
                                            Update::AssistantDelta(text) => {
                                                if let Some((_, buf)) = pending_deltas
                                                    .iter_mut()
                                                    .find(|(s, _)| s == &session)
                                                {
                                                    buf.push_str(&text);
                                                } else {
                                                    pending_deltas.push((session, text));
                                                }
                                            }
                                            other => {
                                                for (s, buf) in pending_deltas.drain(..) {
                                                    immediate.push(CoalescedEvent::Agent(
                                                        s,
                                                        Update::AssistantDelta(buf),
                                                    ));
                                                }
                                                immediate
                                                    .push(CoalescedEvent::Agent(session, other));
                                            }
                                        }
                                    }
                                }
                                Ok(BackendEvent::Interactions(payload)) => {
                                    for (s, buf) in pending_deltas.drain(..) {
                                        immediate.push(CoalescedEvent::Agent(
                                            s,
                                            Update::AssistantDelta(buf),
                                        ));
                                    }
                                    immediate.push(CoalescedEvent::Interactions(payload));
                                }
                                Err(_) => break,
                            }
                        }
                    }
                    for (s, buf) in pending_deltas.drain(..) {
                        immediate.push(CoalescedEvent::Agent(s, Update::AssistantDelta(buf)));
                    }
                    last_delta_flush = std::time::Instant::now();
                } else if !pending_deltas.is_empty() {
                    for (s, buf) in pending_deltas.drain(..) {
                        immediate.push(CoalescedEvent::Agent(s, Update::AssistantDelta(buf)));
                    }
                    last_delta_flush = std::time::Instant::now();
                }
                if immediate.is_empty() {
                    continue;
                }
                let updated = this.update(cx, |this, cx| {
                    for ev in immediate {
                        match ev {
                            CoalescedEvent::Agent(session, update) => {
                                this.apply_agent_update(session, update, cx);
                            }
                            CoalescedEvent::Interactions(payload) => {
                                this.interactions_event(&payload, cx);
                            }
                        }
                    }
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();

        let mut this = Self {
            threads: Vec::new(),
            active: 0,
            sidebar_open: true,
            sidebar_mode: SidebarMode::Files,
            agent_dock_open: true,
            view: ViewKind::Editor,
            workspace_override: None,
            lsp: lsp_manager,
            editor,
            editor_split,
            editor_split_open: false,
            focused_editor: EditorGroup::Primary,
            format_on_save: false,
            soft_wrap: false,
            editor_font_size: 13.,
            preview,
            preview_open: false,
            diff_panel,
            explorer,
            search_panel,
            lsp_errors: 0,
            lsp_warnings: 0,
            _lsp_diag_pump: lsp_diag_pump,
            quick_open_open: false,
            quick_open_query,
            quick_open_loading: false,
            workspace_files: Vec::new(),
            symbol_picker_open: false,
            symbol_picker_mode: SymbolMode::Document,
            symbol_picker_query,
            symbol_items: Vec::new(),
            symbol_loading: false,
            theme: palette::active(),
            custom_theme_id: None,
            icon_theme_id: None,
            installed_extensions,
            extensions_tab: ExtensionsTab::BrowseZed,
            extensions_query,
            extensions_results: Vec::new(),
            extensions_loading: false,
            extensions_loaded_once: false,
            extensions_installing: HashSet::new(),
            extensions_notice: None,
            velum_plugins: Vec::new(),
            plugin_repo_input,
            plugin_preview: None,
            plugin_busy: false,
            branch_menu_open: false,
            branches: Vec::new(),
            branch_input,
            branch_error: None,
            toolchains: Vec::new(),
            toolchain_installing: HashSet::new(),
            toolchain_notice: None,
            toolchain_banner_dismissed: HashSet::new(),
            gojo_installed: toolchains::find_gojo_binary().is_some(),
            gojo_menu_open: false,
            gojo_busy: false,
            gojo_notice: None,
            saved_primary_tabs: Vec::new(),
            saved_split_tabs: Vec::new(),
            inline_edit_open: false,
            inline_edit_input,
            inline_edit_target: None,
            inline_edit_pending_ref: None,
            inline_edit_diff_ready: None,
            goto_line_open: false,
            goto_line_query,
            modal_selected_index: 0,
            recent_workspaces: vec![initial_workspace.clone()],
            workspace_menu_open: false,
            fs_tx,
            fs_watcher,
            _fs_watcher_pump: fs_watcher_pump,
            auto_check_updates: true,
            update_state: updater::UpdateState::Idle,
            checkpoints: checkpoints::CheckpointStore::new(),
            checkpoint_banner_dismissed: false,
            quick_fix_open: false,
            quick_fix_loading: false,
            quick_fix_items: Vec::new(),
            transcript,
            composer,
            backend: Backend::Starting,
            yolo: false,
            provider: Provider::default(),
            options: RunOptions::default(),
            catalogs: load_catalog_cache(),
            catalog_loading: HashSet::new(),
            provider_list: None,
            model_menu: false,
            provider_menu: false,
            reasoning_menu: false,
            history: Vec::new(),
            board: None,
            bots_view: None,
            memory_view: None,
            panel_error: None,
            pending_bot: None,
            card_title,
            memory_query,
            memory_title,
            memory_body,
            palette_query,
            selected_note: None,
            pending_context: Vec::new(),
            notifications: Vec::new(),
            palette_open: false,
            notifications_open: false,
            more_menu: false,
            branch: String::new(),
            terminal: None,
            terminal_open: false,
            _terminal_events: None,
            window_handle: window.window_handle(),
            _tray: tray,
            _subscriptions: vec![
                send_on_enter,
                transcript_events,
                card_on_enter,
                memory_on_enter,
                palette_events,
                quick_open_events,
                symbol_picker_events,
                branch_input_events,
                inline_edit_events,
                goto_line_events,
                extensions_query_events,
                plugin_repo_events,
                editor_events,
                editor_split_events,
                preview_events,
                diff_events,
                search_events,
                explorer_events,
            ],
        };
        this.load_branch(cx);
        this.refresh_file_index(cx);
        this.scan_toolchains(cx);
        this
    }

    fn backend_ready(&mut self, app: backend::AppHandle, cx: &mut Context<Self>) {
        self.load_history(app.clone(), cx);
        self.velum_plugins = backend::plugins_list(&app);
        // Restore this shell's saved settings before the first thread picks
        // up the default provider and approval mode.
        if let Ok(Some(profile)) = backend::preferences(&app) {
            self.apply_shell_preferences(&profile);
        }
        self.apply_theme_to_cx(cx);
        let font_size = self.editor_font_size;
        self.editor
            .update(cx, |e, cx| e.set_font_size(font_size, cx));
        self.editor_split
            .update(cx, |e, cx| e.set_font_size(font_size, cx));
        self.backend = Backend::Ready { app, sessions: 0 };
        self.new_thread(cx);
        self.sync_workspace_views(cx);
        self.restore_saved_session_tabs(cx);
        // Sidebar badges come from the real board and bot list.
        self.load_board(cx);
        self.load_bots(cx);
        if self.auto_check_updates {
            self.check_for_updates(false, cx);
        }
    }

    /// Applies `settings.gpui` from the shared preferences profile.
    fn apply_shell_preferences(&mut self, profile: &serde_json::Value) {
        let Some(gpui) = profile.get("settings").and_then(|s| s.get("gpui")) else {
            return;
        };
        if let Some(provider) = gpui
            .get("provider")
            .cloned()
            .and_then(|v| serde_json::from_value::<Provider>(v).ok())
        {
            self.provider = provider;
        }
        if let Some(model) = gpui.get("model").and_then(serde_json::Value::as_str) {
            self.options.model = model.to_owned();
        }
        if let Some(reasoning) = gpui.get("reasoning").and_then(serde_json::Value::as_str) {
            self.options.reasoning = reasoning.to_owned();
        }
        if let Some(yolo) = gpui.get("yolo").and_then(serde_json::Value::as_bool) {
            self.yolo = yolo;
        }
        if let Some(open) = gpui
            .get("sidebar_open")
            .and_then(serde_json::Value::as_bool)
        {
            self.sidebar_open = open;
        }
        if let Some(open) = gpui
            .get("agent_dock_open")
            .and_then(serde_json::Value::as_bool)
        {
            self.agent_dock_open = open;
        }
        if let Some(mode) = gpui.get("sidebar_mode").and_then(serde_json::Value::as_str) {
            self.sidebar_mode = match mode {
                "threads" => SidebarMode::Threads,
                "search" => SidebarMode::Search,
                _ => SidebarMode::Files,
            };
        }
        if let Some(ws) = gpui.get("workspace").and_then(serde_json::Value::as_str) {
            if !ws.is_empty() && std::path::Path::new(ws).is_dir() {
                self.workspace_override = Some(ws.to_owned());
            }
        }
        if let Some(split) = gpui
            .get("editor_split_open")
            .and_then(serde_json::Value::as_bool)
        {
            self.editor_split_open = split;
        }
        if let Some(fmt) = gpui
            .get("format_on_save")
            .and_then(serde_json::Value::as_bool)
        {
            self.format_on_save = fmt;
        }
        if let Some(wrap) = gpui.get("soft_wrap").and_then(serde_json::Value::as_bool) {
            self.soft_wrap = wrap;
        }
        if let Some(size) = gpui
            .get("editor_font_size")
            .and_then(serde_json::Value::as_f64)
        {
            self.editor_font_size = (size as f32).clamp(9., 28.);
        }
        if let Some(theme_id) = gpui.get("theme").and_then(serde_json::Value::as_str) {
            self.theme = palette::AppTheme::from_id(theme_id);
        }
        self.custom_theme_id = gpui
            .get("custom_theme")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        self.icon_theme_id = gpui
            .get("icon_theme")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if self.icon_theme_id.is_none() {
            // Auto-pick an installed icon theme if the user already installed one.
            self.icon_theme_id = self
                .installed_extensions
                .iter()
                .filter(|ext| ext.enabled)
                .flat_map(|ext| ext.icon_themes.iter())
                .next()
                .map(|t| t.id.clone());
        }
        if let Some(auto) = gpui
            .get("auto_check_updates")
            .and_then(serde_json::Value::as_bool)
        {
            self.auto_check_updates = auto;
        }
        if let Some(tabs) = gpui.get("open_tabs").and_then(serde_json::Value::as_array) {
            self.saved_primary_tabs = tabs
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_owned)
                .collect();
        }
        if let Some(tabs) = gpui.get("split_tabs").and_then(serde_json::Value::as_array) {
            self.saved_split_tabs = tabs
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_owned)
                .collect();
        }
        if let Some(recent) = gpui
            .get("recent_workspaces")
            .and_then(serde_json::Value::as_array)
        {
            let mut loaded = Vec::new();
            for item in recent.iter().filter_map(serde_json::Value::as_str) {
                if std::path::Path::new(item).is_dir() {
                    record_recent_workspace(&mut loaded, item);
                }
            }
            // Reverse so MRU order from JSON is preserved.
            let ordered: Vec<String> = recent
                .iter()
                .filter_map(serde_json::Value::as_str)
                .filter(|p| std::path::Path::new(p).is_dir())
                .map(str::to_owned)
                .take(12)
                .collect();
            if !ordered.is_empty() {
                self.recent_workspaces = ordered;
            } else if !loaded.is_empty() {
                self.recent_workspaces = loaded;
            }
        }
    }

    /// Persists this shell's settings without blocking the UI thread.
    fn save_shell_preferences(&self) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let gpui = serde_json::json!({
            "provider": self.provider,
            "model": self.options.model,
            "reasoning": self.options.reasoning,
            "yolo": self.yolo,
            "sidebar_open": self.sidebar_open,
            "agent_dock_open": self.agent_dock_open,
            "editor_split_open": self.editor_split_open,
            "format_on_save": self.format_on_save,
            "soft_wrap": self.soft_wrap,
            "editor_font_size": self.editor_font_size,
            "theme": self.theme.id(),
            "custom_theme": self.custom_theme_id,
            "icon_theme": self.icon_theme_id,
            "auto_check_updates": self.auto_check_updates,
            "open_tabs": self.saved_primary_tabs,
            "split_tabs": self.saved_split_tabs,
            "recent_workspaces": self.recent_workspaces,
            "sidebar_mode": match self.sidebar_mode {
                SidebarMode::Files => "files",
                SidebarMode::Search => "search",
                SidebarMode::Threads => "threads",
            },
            "workspace": self.workspace_override,
        });
        std::thread::spawn(move || {
            let _ = backend::save_shell_preferences(&app, gpui);
        });
    }

    fn sync_session_tabs_and_save(&mut self, cx: &App) {
        let primary: Vec<String> = self
            .editor
            .read(cx)
            .open_tab_paths()
            .into_iter()
            .take(16)
            .map(|p| p.display().to_string())
            .collect();
        let split: Vec<String> = self
            .editor_split
            .read(cx)
            .open_tab_paths()
            .into_iter()
            .take(16)
            .map(|p| p.display().to_string())
            .collect();
        if primary != self.saved_primary_tabs || split != self.saved_split_tabs {
            self.saved_primary_tabs = primary;
            self.saved_split_tabs = split;
            self.save_shell_preferences();
        }
    }

    fn restore_saved_session_tabs(&mut self, cx: &mut Context<Self>) {
        let primary_paths: Vec<PathBuf> = self
            .saved_primary_tabs
            .iter()
            .map(PathBuf::from)
            .filter(|p| p.is_file())
            .collect();
        let split_paths: Vec<PathBuf> = self
            .saved_split_tabs
            .iter()
            .map(PathBuf::from)
            .filter(|p| p.is_file())
            .collect();
        if primary_paths.is_empty() && split_paths.is_empty() {
            return;
        }
        let editor = self.editor.clone();
        let editor_split = self.editor_split.clone();
        let _ = self.window_handle.update(cx, |_, window, cx| {
            for path in primary_paths {
                editor.update(cx, |e, cx| e.open_file(path, None, None, window, cx));
            }
            for path in split_paths {
                editor_split.update(cx, |e, cx| e.open_file(path, None, None, window, cx));
            }
        });
    }

    /// Reloads any unmodified open tabs that changed on disk and refreshes
    /// Explorer, Quick Open index, and Git Diff (e.g. after an AI agent turn
    /// or Gojo pull modifies workspace files).
    pub(crate) fn sync_disk_changes(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.explorer.update(cx, |e, cx| e.refresh(cx));
        self.diff_panel.update(cx, |d, cx| d.refresh(cx));
        self.refresh_file_index(cx);
        self.load_branch(cx);
        let editor = self.editor.clone();
        let editor_split = self.editor_split.clone();
        if let Some(window) = window {
            editor.update(cx, |e, cx| e.reload_changed_from_disk(window, cx));
            editor_split.update(cx, |e, cx| e.reload_changed_from_disk(window, cx));
        } else {
            let _ = self.window_handle.update(cx, |_, window, cx| {
                editor.update(cx, |e, cx| e.reload_changed_from_disk(window, cx));
                editor_split.update(cx, |e, cx| e.reload_changed_from_disk(window, cx));
            });
        }
    }

    pub(crate) fn has_gojo_support(&self) -> bool {
        let ws = PathBuf::from(self.workspace_path());
        ws.join("place.json").is_file()
            || (self.gojo_installed
                && self
                    .toolchains
                    .iter()
                    .any(|t| t.spec.key == "luau" && t.detected_in_workspace))
    }

    pub(crate) fn run_gojo_action(
        &mut self,
        action: toolchains::GojoAction,
        cx: &mut Context<Self>,
    ) {
        if self.gojo_busy {
            return;
        }
        if matches!(
            action,
            toolchains::GojoAction::Push
                | toolchains::GojoAction::PushDryRun
                | toolchains::GojoAction::PushCreate
        ) {
            self.save_all_files(cx);
        }
        self.gojo_busy = true;
        self.gojo_notice = None;
        cx.notify();

        let workspace = PathBuf::from(self.workspace_path());
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(toolchains::run_gojo(&workspace, action));
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.gojo_busy = false;
                match result {
                    Ok(msg) => {
                        this.gojo_notice = Some((msg.clone(), false));
                        this.notifications.push(Notification {
                            tab: None,
                            text: msg,
                            error: false,
                        });
                        if action == toolchains::GojoAction::Pull {
                            this.sync_disk_changes(None, cx);
                        }
                    }
                    Err(err) => {
                        this.gojo_notice = Some((err.clone(), true));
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

    pub(crate) fn set_theme(&mut self, theme: palette::AppTheme, cx: &mut Context<Self>) {
        self.theme = theme;
        self.custom_theme_id = None;
        self.apply_theme_to_cx(cx);
        self.save_shell_preferences();
        cx.notify();
    }

    pub(crate) fn set_custom_theme(&mut self, theme_id: String, cx: &mut Context<Self>) {
        if extensions::find_installed_theme(&self.installed_extensions, &theme_id).is_none() {
            return;
        }
        self.custom_theme_id = Some(theme_id);
        self.apply_theme_to_cx(cx);
        self.save_shell_preferences();
        cx.notify();
    }

    pub(crate) fn set_icon_theme(&mut self, icon_theme_id: Option<String>, cx: &mut Context<Self>) {
        match &icon_theme_id {
            Some(id) => {
                let Some(spec) =
                    extensions::find_installed_icon_theme(&self.installed_extensions, id)
                else {
                    return;
                };
                match extensions::set_active_icon_theme(Some(spec)) {
                    Ok(count) => {
                        self.icon_theme_id = Some(id.clone());
                        self.extensions_notice = Some((
                            format!(
                                "Activated icon theme {} ({count} icon mappings).",
                                spec.name
                            ),
                            false,
                        ));
                    }
                    Err(err) => {
                        self.extensions_notice = Some((err, true));
                        cx.notify();
                        return;
                    }
                }
            }
            None => {
                let _ = extensions::set_active_icon_theme(None);
                self.icon_theme_id = None;
                self.extensions_notice =
                    Some(("Switched back to default built-in icons.".into(), false));
            }
        }
        self.save_shell_preferences();
        self.explorer.update(cx, |_, cx| cx.notify());
        self.editor.update(cx, |_, cx| cx.notify());
        self.editor_split.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    fn apply_icon_theme(&self) {
        if let Some(id) = &self.icon_theme_id {
            if let Some(spec) =
                extensions::find_installed_icon_theme(&self.installed_extensions, id)
            {
                let _ = extensions::set_active_icon_theme(Some(spec));
                return;
            }
        }
        let _ = extensions::set_active_icon_theme(None);
    }

    fn apply_theme_to_cx(&self, cx: &mut Context<Self>) {
        self.apply_icon_theme();
        if let Some(custom_id) = &self.custom_theme_id {
            if let Some(custom) =
                extensions::find_installed_theme(&self.installed_extensions, custom_id)
            {
                if let Ok(config) = serde_json::from_str::<ThemeConfig>(&custom.theme_config_json) {
                    palette::set_custom_palette(Some(custom.palette.into()));
                    Theme::change(custom.mode(), None, cx);
                    Theme::global_mut(cx).apply_config(&Rc::new(config));
                    return;
                }
            }
        }
        palette::set_active(self.theme);
        if let Ok(config) = serde_json::from_str::<ThemeConfig>(self.theme.json()) {
            Theme::change(self.theme.mode(), None, cx);
            Theme::global_mut(cx).apply_config(&Rc::new(config));
        }
    }

    pub(crate) fn refresh_extensions_view(&mut self, cx: &mut Context<Self>) {
        self.installed_extensions = extensions::load_installed();
        extensions::sync_language_associations(&self.installed_extensions);
        self.load_velum_plugins(cx);
        if !self.extensions_loaded_once
            && matches!(
                self.extensions_tab,
                ExtensionsTab::BrowseZed | ExtensionsTab::BrowseOpenVsx
            )
        {
            self.extensions_loaded_once = true;
            let q = self.extensions_query.read(cx).value().to_string();
            self.search_extensions(q, cx);
        }
        cx.notify();
    }

    pub(crate) fn switch_extensions_tab(&mut self, tab: ExtensionsTab, cx: &mut Context<Self>) {
        self.extensions_tab = tab;
        self.extensions_notice = None;
        match tab {
            ExtensionsTab::BrowseZed | ExtensionsTab::BrowseOpenVsx => {
                let q = self.extensions_query.read(cx).value().to_string();
                self.search_extensions(q, cx);
            }
            ExtensionsTab::Installed => {
                self.installed_extensions = extensions::load_installed();
            }
            ExtensionsTab::VelumPlugins => {
                self.load_velum_plugins(cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn search_extensions(&mut self, query: String, cx: &mut Context<Self>) {
        let source = match self.extensions_tab {
            ExtensionsTab::BrowseOpenVsx => extensions::ExtensionSource::OpenVsx,
            _ => extensions::ExtensionSource::Zed,
        };
        self.extensions_loading = true;
        self.extensions_notice = None;
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let res = match source {
                extensions::ExtensionSource::Zed => extensions::search_zed(&query),
                extensions::ExtensionSource::OpenVsx => extensions::search_open_vsx(&query, None),
            };
            let _ = tx.send(res);
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.extensions_loading = false;
                match res {
                    Ok(items) => {
                        this.extensions_results = items;
                    }
                    Err(err) => {
                        this.extensions_notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn install_extension(
        &mut self,
        item: extensions::MarketplaceItem,
        cx: &mut Context<Self>,
    ) {
        if !self.extensions_installing.insert(item.id.clone()) {
            return;
        }
        self.extensions_notice = Some((format!("Installing {}…", item.name), false));
        let item_id = item.id.clone();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(extensions::install_marketplace_item(&item));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.extensions_installing.remove(&item_id);
                match res {
                    Ok((installed, all)) => {
                        this.installed_extensions = all;
                        let mut parts = Vec::new();
                        if !installed.themes.is_empty() {
                            parts.push(format!("{} color theme(s)", installed.themes.len()));
                        }
                        if !installed.icon_themes.is_empty() {
                            parts.push(format!("{} icon theme(s)", installed.icon_themes.len()));
                        }
                        if !installed.file_associations.is_empty() {
                            parts.push(format!(
                                "{} file association(s)",
                                installed.file_associations.len()
                            ));
                        }
                        if installed.snippet_count > 0 {
                            parts.push(format!("{} snippet pack(s)", installed.snippet_count));
                        }

                        // Auto-activate the first contributed icon theme or color theme immediately!
                        let want_light = this.theme.mode() == ThemeMode::Light;
                        if let Some(icon_theme) = installed
                            .icon_themes
                            .iter()
                            .find(|t| t.is_light == want_light)
                            .or_else(|| installed.icon_themes.first())
                        {
                            if let Ok(count) = extensions::set_active_icon_theme(Some(icon_theme)) {
                                this.icon_theme_id = Some(icon_theme.id.clone());
                                this.save_shell_preferences();
                                this.explorer.update(cx, |_, cx| cx.notify());
                                this.editor.update(cx, |_, cx| cx.notify());
                                this.editor_split.update(cx, |_, cx| cx.notify());
                                parts.push(format!(
                                    "activated '{}' ({count} icons)",
                                    icon_theme.name
                                ));
                            }
                        }
                        if let Some(color_theme) = installed
                            .themes
                            .iter()
                            .find(|t| t.is_light == want_light)
                            .or_else(|| installed.themes.first())
                        {
                            this.custom_theme_id = Some(color_theme.id.clone());
                            this.apply_theme_to_cx(cx);
                            this.save_shell_preferences();
                            parts.push(format!("activated '{}'", color_theme.name));
                        }

                        let detail = if parts.is_empty() {
                            "Installed (no color/icon theme or file-type grammar found; note: VS Code JS / Zed WASM runtime extensions require native LSP toolchains in Settings)".to_owned()
                        } else {
                            format!("Installed & {}", parts.join(" · "))
                        };
                        this.extensions_notice = Some((
                            format!("{} v{} — {detail}.", installed.name, installed.version),
                            false,
                        ));
                    }
                    Err(err) => {
                        this.extensions_notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn toggle_extension_enabled(
        &mut self,
        id: String,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        match extensions::toggle_extension(&id, enabled) {
            Ok(all) => {
                self.installed_extensions = all;
                self.apply_theme_to_cx(cx);
                self.explorer.update(cx, |_, cx| cx.notify());
                self.editor.update(cx, |_, cx| cx.notify());
                self.editor_split.update(cx, |_, cx| cx.notify());
                self.extensions_notice = None;
            }
            Err(err) => self.extensions_notice = Some((err, true)),
        }
        cx.notify();
    }

    pub(crate) fn remove_extension(&mut self, id: String, cx: &mut Context<Self>) {
        match extensions::uninstall_extension(&id) {
            Ok(all) => {
                self.installed_extensions = all;
                let mut prefs_changed = false;
                if self
                    .custom_theme_id
                    .as_deref()
                    .is_some_and(|tid| tid.starts_with(&format!("{id}::")))
                {
                    self.custom_theme_id = None;
                    prefs_changed = true;
                }
                if self
                    .icon_theme_id
                    .as_deref()
                    .is_some_and(|tid| tid.starts_with(&format!("{id}::")))
                {
                    self.icon_theme_id = None;
                    prefs_changed = true;
                }
                if prefs_changed {
                    self.save_shell_preferences();
                }
                self.apply_theme_to_cx(cx);
                self.explorer.update(cx, |_, cx| cx.notify());
                self.editor.update(cx, |_, cx| cx.notify());
                self.editor_split.update(cx, |_, cx| cx.notify());
                self.extensions_notice = Some(("Extension uninstalled.".into(), false));
            }
            Err(err) => self.extensions_notice = Some((err, true)),
        }
        cx.notify();
    }

    pub(crate) fn open_extensions_folder(&self) {
        let root = extensions::extensions_root();
        let _ = std::fs::create_dir_all(&root);
        if let Some(app) = self.app_handle() {
            let _ = backend::open_path(&app, &root.display().to_string());
        }
    }

    pub(crate) fn load_velum_plugins(&mut self, cx: &mut Context<Self>) {
        if let Some(app) = self.app_handle() {
            self.velum_plugins = backend::plugins_list(&app);
            cx.notify();
        }
    }

    pub(crate) fn preview_velum_plugin(&mut self, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let repo = self.plugin_repo_input.read(cx).value().trim().to_owned();
        if repo.is_empty() {
            self.extensions_notice = Some(("Enter a GitHub repository (owner/repo).".into(), true));
            cx.notify();
            return;
        }
        self.plugin_busy = true;
        self.plugin_preview = None;
        self.extensions_notice = Some((format!("Fetching {repo}…"), false));
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::plugins_preview(&app, &repo, None));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.plugin_busy = false;
                match res {
                    Ok(preview) => {
                        this.extensions_notice = Some((
                            format!(
                                "Reviewed {} v{} — confirm Install below.",
                                preview.manifest.name, preview.manifest.version
                            ),
                            false,
                        ));
                        this.plugin_preview = Some(preview);
                    }
                    Err(err) => {
                        this.extensions_notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn install_velum_plugin(&mut self, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let Some(preview) = self.plugin_preview.clone() else {
            return;
        };
        let repo = preview.origin.repository.clone();
        let digest = preview.digest.clone();
        self.plugin_busy = true;
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::plugins_install(&app, &repo, &digest));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.plugin_busy = false;
                match res {
                    Ok(()) => {
                        this.plugin_preview = None;
                        this.load_velum_plugins(cx);
                        this.extensions_notice = Some((
                            format!("Installed Velum plugin {}.", preview.manifest.name),
                            false,
                        ));
                    }
                    Err(err) => this.extensions_notice = Some((err, true)),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn toggle_velum_plugin(
        &mut self,
        id: String,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(app) = self.app_handle() else {
            return;
        };
        match backend::plugins_enable(&app, &id, enabled) {
            Ok(()) => self.load_velum_plugins(cx),
            Err(err) => self.extensions_notice = Some((err, true)),
        }
        cx.notify();
    }

    pub(crate) fn remove_velum_plugin(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        match backend::plugins_remove(&app, &id) {
            Ok(()) => {
                self.load_velum_plugins(cx);
                self.extensions_notice = Some(("Velum plugin removed.".into(), false));
            }
            Err(err) => self.extensions_notice = Some((err, true)),
        }
        cx.notify();
    }

    /// The backend handle, once startup finished.
    fn app_handle(&self) -> Option<backend::AppHandle> {
        match &self.backend {
            Backend::Ready { app, .. } => Some(app.clone()),
            _ => None,
        }
    }

    /// The folder panels, explorer, and the agent work in.
    fn workspace_path(&self) -> String {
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

    fn active_editor(&self) -> Entity<EditorPane> {
        if self.editor_split_open && self.focused_editor == EditorGroup::Secondary {
            self.editor_split.clone()
        } else {
            self.editor.clone()
        }
    }

    fn set_focused_editor(&mut self, group: EditorGroup, cx: &mut Context<Self>) {
        self.focused_editor = group;
        self.editor.update(cx, |e, cx| {
            e.set_focused_group(group == EditorGroup::Primary, cx)
        });
        self.editor_split.update(cx, |e, cx| {
            e.set_focused_group(group == EditorGroup::Secondary, cx)
        });
    }

    fn handle_editor_event(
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
                if !self.pending_context.contains(path) {
                    self.pending_context.push(path.clone());
                }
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
                self.refresh_outline(cx);
            }
            EditorEvent::OpenPreview { path, content } => {
                self.open_file_preview(path.clone(), content.clone(), window, cx);
            }
            EditorEvent::TextChanged { path, content } => {
                if self.preview_open {
                    self.preview.update(cx, |p, cx| {
                        p.update_markdown_if_matching(path, content.clone(), cx);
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

    fn open_to_side(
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
        self.save_shell_preferences();
        cx.notify();
    }

    /// Keeps Explorer, Editor breadcrumbs, Quick Open index, and git branch aligned.
    fn sync_workspace_views(&mut self, cx: &mut Context<Self>) {
        let ws = self.workspace_path();
        record_recent_workspace(&mut self.recent_workspaces, &ws);
        self.fs_watcher = Some(watcher::WorkspaceWatcher::start(
            PathBuf::from(&ws),
            self.fs_tx.clone(),
        ));
        self.lsp.set_workspace(PathBuf::from(&ws));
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
        let workspace = PathBuf::from(self.workspace_path());
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(toolchains::scan_workspace(&workspace));
        });
        cx.spawn(async move |this, cx| {
            let Ok(list) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.toolchains = list;
                cx.notify();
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
        let version = info.version.clone();
        self.update_state = updater::UpdateState::Downloading {
            version: version.clone(),
        };
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(updater::download_and_launch_installer(&info));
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
    fn missing_banner_toolchain(&self, cx: &App) -> Option<toolchains::ToolchainStatus> {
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

    fn toolchain_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some(tc) = self.missing_banner_toolchain(cx) {
            let key = tc.spec.key.to_owned();
            let dismiss_key = key.clone();
            let installing = self.toolchain_installing.contains(tc.spec.key);
            return Some(
                h_flex()
                    .h(px(30.))
                    .flex_none()
                    .px_3()
                    .gap_2()
                    .bg(c::surface())
                    .border_b_1()
                    .border_color(c::border())
                    .text_xs()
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
        self.inline_edit_target = Some(target);
        self.inline_edit_open = true;
        self.quick_open_open = false;
        self.symbol_picker_open = false;
        self.branch_menu_open = false;
        self.gojo_menu_open = false;
        self.palette_open = false;
        self.notifications_open = false;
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
        self.inline_edit_pending_ref = Some(target.display_ref.clone());
        self.inline_edit_diff_ready = None;
        if self.view != ViewKind::Chat {
            self.agent_dock_open = true;
        }
        if let Err(error) = backend::send(app, &session, &prompt, self.yolo) {
            self.inline_edit_pending_ref = None;
            self.push(
                self.active,
                Entry::Notice {
                    text: error.into(),
                    error: true,
                },
                cx,
            );
        }
        cx.notify();
    }

    fn checkpoint_review_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.checkpoint_banner_dismissed {
            return None;
        }
        let cp = self.checkpoints.latest()?;
        if cp.touched_files.is_empty() {
            return None;
        }
        let count = cp.touched_files.len();
        let label = cp.label.clone();
        Some(
            h_flex()
                .h(px(30.))
                .flex_none()
                .px_3()
                .gap_2()
                .bg(c::surface())
                .border_b_1()
                .border_color(c::accent())
                .text_xs()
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
                        .label("Restore Checkpoint")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.restore_last_checkpoint(Some(window), cx);
                        })),
                )
                .child(
                    Button::new("checkpoint-keep")
                        .primary()
                        .xsmall()
                        .label("Keep")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.checkpoint_banner_dismissed = true;
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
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

    fn inline_edit_diff_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let target = self.inline_edit_diff_ready.clone()?;
        Some(
            h_flex()
                .h(px(30.))
                .flex_none()
                .px_3()
                .gap_2()
                .bg(c::surface())
                .border_b_1()
                .border_color(c::green())
                .text_xs()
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

    pub(crate) fn open_workspace_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_open = true;
        self.sidebar_mode = SidebarMode::Search;
        self.save_shell_preferences();
        self.search_panel
            .update(cx, |s, cx| s.focus_input(window, cx));
        cx.notify();
    }

    pub(crate) fn open_workspace_replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
        if preview::is_image_path(&path) {
            self.preview_open = true;
            self.preview.update(cx, |p, cx| {
                p.set_obscured(false, cx);
                p.open_image(path, cx);
            });
            cx.notify();
            return;
        }
        self.active_editor()
            .update(cx, |e, cx| e.open_file(path, row, col, window, cx));
        cx.notify();
    }

    /// Closes every tab at or below `path` in both editor splits (used after
    /// the explorer deletes or renames something on disk).
    fn close_editor_paths(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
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
    fn handle_path_renamed(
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
    fn refresh_outline(&mut self, cx: &mut Context<Self>) {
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

    fn open_file_preview(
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
            self.preview.update(cx, |p, cx| p.set_obscured(true, cx));
            cx.notify();
            return;
        }
        if let Some((path, content)) = self.active_editor().read(cx).active_file_snapshot(cx) {
            if preview::is_markdown_path(&path) || preview::is_html_path(&path) {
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

    pub(crate) fn save_active_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let format_on_save = self.format_on_save;
        self.active_editor().update(cx, |e, cx| {
            e.save_active_with_format(format_on_save, window, cx)
        });
    }

    fn save_all_files(&mut self, cx: &mut Context<Self>) {
        self.editor.update(cx, |e, cx| e.save_all(cx));
        self.editor_split.update(cx, |e, cx| e.save_all(cx));
    }

    pub(crate) fn toggle_agent_dock(&mut self, cx: &mut Context<Self>) {
        if self.view == ViewKind::Chat {
            self.view = ViewKind::Editor;
            self.agent_dock_open = true;
        } else {
            self.agent_dock_open = !self.agent_dock_open;
        }
        self.save_shell_preferences();
        cx.notify();
    }

    fn pick_file_to_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    pub(crate) fn toggle_workspace_menu(&mut self, cx: &mut Context<Self>) {
        self.workspace_menu_open = !self.workspace_menu_open;
        if self.workspace_menu_open {
            self.branch_menu_open = false;
            self.gojo_menu_open = false;
            self.palette_open = false;
            self.quick_open_open = false;
            self.symbol_picker_open = false;
            self.inline_edit_open = false;
            self.goto_line_open = false;
        }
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

    fn has_any_overlay_open(&self) -> bool {
        self.quick_open_open
            || self.symbol_picker_open
            || self.palette_open
            || self.inline_edit_open
            || self.goto_line_open
            || self.quick_fix_open
            || self.branch_menu_open
            || self.gojo_menu_open
            || self.workspace_menu_open
            || self.notifications_open
            || self.more_menu
            || self.provider_menu
            || self.model_menu
            || self.reasoning_menu
    }

    fn close_all_overlays(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.quick_open_open = false;
        self.symbol_picker_open = false;
        self.palette_open = false;
        self.inline_edit_open = false;
        self.inline_edit_target = None;
        self.goto_line_open = false;
        self.quick_fix_open = false;
        self.branch_menu_open = false;
        self.gojo_menu_open = false;
        self.workspace_menu_open = false;
        self.notifications_open = false;
        self.more_menu = false;
        self.provider_menu = false;
        self.model_menu = false;
        self.reasoning_menu = false;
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
        cx.notify();
    }

    fn handle_modal_capture_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.has_any_overlay_open() {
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
        if key != "up" && key != "down" {
            return;
        }
        let count = if self.quick_open_open {
            let q = self.quick_open_query.read(cx).value().to_string();
            explorer::filter_files(&self.workspace_files, &q, 18).len()
        } else if self.symbol_picker_open {
            let q = self.symbol_picker_query.read(cx).value().to_string();
            lsp::filter_symbols(&self.symbol_items, &q, 24).len()
        } else if self.palette_open {
            self.palette_visible_count(cx)
        } else if self.quick_fix_open {
            self.quick_fix_items.len()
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
        cx.stop_propagation();
        cx.notify();
    }

    pub(crate) fn open_quick_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_all_overlays(window, cx);
        self.quick_open_open = true;
        self.modal_selected_index = 0;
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
        self.close_all_overlays(window, cx);
        self.symbol_picker_open = true;
        self.symbol_picker_mode = mode;
        self.modal_selected_index = 0;
        self.symbol_picker_query.update(cx, |s, cx| {
            s.set_value("", window, cx);
            s.focus(window, cx);
        });
        self.query_symbols(cx);
        cx.notify();
    }

    pub(crate) fn close_symbol_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.symbol_picker_open = false;
        self.symbol_picker_query
            .update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();
    }

    fn query_symbols(&mut self, cx: &mut Context<Self>) {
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

    fn symbol_picker_run_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
        self.branch_menu_open = true;
        self.quick_open_open = false;
        self.symbol_picker_open = false;
        self.palette_open = false;
        self.notifications_open = false;
        self.branch_error = None;
        self.branch_input
            .update(cx, |s, cx| s.set_value("", window, cx));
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
        cx.notify();
    }

    fn quick_open_run_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.quick_open_query.read(cx).value().to_string();
        let matches = explorer::filter_files(&self.workspace_files, &query, 18);
        let chosen = if matches.is_empty() {
            None
        } else {
            let ix = self.modal_selected_index.min(matches.len() - 1);
            Some(matches[ix].path.clone())
        };
        self.close_quick_open(window, cx);
        if let Some(path) = chosen {
            self.open_in_editor(path, None, None, window, cx);
        }
    }

    fn refresh_file_index(&mut self, cx: &mut Context<Self>) {
        let root = PathBuf::from(self.workspace_path());
        self.quick_open_loading = true;
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(explorer::index_workspace_files(&root));
        });
        cx.spawn(async move |this, cx| {
            let Ok(files) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.workspace_files = files;
                this.quick_open_loading = false;
                cx.notify();
            });
        })
        .detach();
    }

    /// Shows a panel, or returns to the editor if it is already open.
    fn open_view(&mut self, kind: ViewKind, cx: &mut Context<Self>) {
        self.view = if self.view == kind {
            ViewKind::Editor
        } else {
            kind
        };
        self.panel_error = None;
        match self.view {
            ViewKind::Diff => self.diff_panel.update(cx, |d, cx| d.refresh(cx)),
            ViewKind::Kanban => self.load_board(cx),
            ViewKind::Bots => self.load_bots(cx),
            ViewKind::Memory => self.load_memory(cx),
            ViewKind::Extensions => self.refresh_extensions_view(cx),
            ViewKind::Chat | ViewKind::Editor | ViewKind::Settings => {}
        }
        cx.notify();
    }

    /// Reads saved conversations for the sidebar off the UI thread.
    fn load_history(&mut self, app: backend::AppHandle, cx: &mut Context<Self>) {
        let (history_tx, history_rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = history_tx.send(backend::history(&app, 40));
        });
        cx.spawn(async move |this, cx| {
            let Ok(history) = history_rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.history = history;
                cx.notify();
            });
        })
        .detach();
    }

    /// The provider of the visible conversation (or the next one).
    fn active_provider(&self) -> Provider {
        self.threads
            .get(self.active)
            .map(|t| t.provider)
            .unwrap_or(self.provider)
    }

    /// Pre-warms installed core providers (Muse, Antigravity, Claude, Codex,
    /// Bonsai, SubQ) in parallel background threads at startup so switching to
    /// Muse or opening its model/reasoning picker has zero cold-start lag.
    fn preload_installed_providers(&mut self, cx: &mut Context<Self>) {
        let providers: Vec<Provider> = self
            .provider_list
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .filter(|info| {
                info.installed
                    && !matches!(
                        info.id,
                        Provider::SillyTavern | Provider::OpenCode | Provider::MiMo
                    )
            })
            .map(|info| info.id)
            .collect();
        for provider in providers {
            if !self.catalog_loading.insert(provider) {
                continue;
            }
            let (tx, rx) = futures::channel::oneshot::channel();
            std::thread::spawn(move || {
                let _ = tx.send(backend::warmup(provider));
            });
            cx.spawn(async move |this, cx| {
                let Ok(catalog) = rx.await else {
                    return;
                };
                let _ = this.update(cx, |this, cx| {
                    this.catalog_loading.remove(&provider);
                    if !catalog.models.is_empty() || !this.catalogs.contains_key(&provider) {
                        this.catalogs.insert(provider, catalog);
                        let snapshot = this.catalogs.clone();
                        std::thread::spawn(move || save_catalog_cache(&snapshot));
                    }
                    cx.notify();
                });
            })
            .detach();
        }
    }

    /// Starts model discovery for a provider if its catalog isn't loaded.
    /// Discovery spawns the provider CLI, so it runs off the UI thread.
    fn ensure_catalog(&mut self, provider: Provider, cx: &mut Context<Self>) {
        if self.catalogs.contains_key(&provider) || !self.catalog_loading.insert(provider) {
            return;
        }
        let (catalog_tx, catalog_rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = catalog_tx.send(backend::models(provider));
        });
        cx.spawn(async move |this, cx| {
            let Ok(catalog) = catalog_rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.catalog_loading.remove(&provider);
                this.catalogs.insert(provider, catalog);
                let snapshot = this.catalogs.clone();
                std::thread::spawn(move || save_catalog_cache(&snapshot));
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens a live thread on the backend; falls back to a notice on failure.
    fn new_thread(&mut self, cx: &mut Context<Self>) {
        let Backend::Ready { app, sessions } = &mut self.backend else {
            return;
        };
        *sessions += 1;
        let id = format!("gpui-{}-{}", std::process::id(), sessions);
        let workspace = self
            .workspace_override
            .clone()
            .or_else(|| std::env::var("VELUM_WORKSPACE").ok());
        // A bot chosen in the Bots panel brings its own provider and model.
        let bot = self.pending_bot.take();
        let (provider, options) = match &bot {
            Some(profile) => (profile.provider, profile.options.clone()),
            None => (self.provider, self.options.clone()),
        };
        let bot_id = bot.as_ref().map(|profile| profile.id.as_str());
        let mut thread = sample::live_thread(id.clone(), id.clone(), provider, options.clone());
        if let Some(profile) = &bot {
            thread.bot = profile.name.clone().into();
            thread.bot_id = Some(profile.id.clone());
        }
        match backend::new_session(app, &id, workspace, provider, options, bot_id) {
            Ok(info) => {
                thread.workspace = info.workspace.clone();
                thread.session = Some(info.id);
                thread.tab = Some(id);
            }
            Err(error) => {
                thread.session = None;
                thread.tab = None;
                thread.entries = vec![Entry::Notice {
                    text: format!("Couldn't start a session: {error}").into(),
                    error: true,
                }];
            }
        }
        self.threads.insert(0, thread);
        self.select(0, cx);
    }

    /// Continues a saved conversation under its durable tab id.
    fn resume(&mut self, tab: String, cx: &mut Context<Self>) {
        // Already open in this window: just switch to it.
        if let Some(ix) = self
            .threads
            .iter()
            .position(|t| t.tab.as_deref() == Some(tab.as_str()))
        {
            self.select(ix, cx);
            return;
        }
        let Some(summary) = self.history.iter().find(|s| s.tab == tab).cloned() else {
            return;
        };
        let Backend::Ready { app, sessions } = &mut self.backend else {
            return;
        };
        *sessions += 1;
        let id = format!("gpui-{}-{}", std::process::id(), sessions);
        // The shell's model choice only applies to its own provider; a saved
        // conversation on another provider resumes with that provider's defaults.
        let options = if summary.provider == self.provider {
            self.options.clone()
        } else {
            RunOptions::default()
        };
        match backend::resume_session(
            app,
            &id,
            &summary.tab,
            summary.workspace.clone(),
            summary.provider,
            options.clone(),
        ) {
            Ok(info) => {
                let mut thread = sample::live_thread(
                    info.id.clone(),
                    summary.tab.clone(),
                    summary.provider,
                    options,
                );
                thread.workspace = info.workspace.clone();
                if let Some(bot) = &info.bot {
                    thread.bot = bot.name.clone().into();
                    thread.bot_id = Some(bot.id.clone());
                }
                thread.title = summary.title.clone().into();
                thread.when = relative_time(summary.modified).into();
                thread.entries = restored_entries(&info.restored);
                if thread.entries.is_empty() {
                    thread.entries.push(Entry::Notice {
                        text: "The saved transcript is empty. Send a message to continue this conversation.".into(),
                        error: false,
                    });
                }
                self.threads.insert(0, thread);
                self.select(0, cx);
            }
            Err(error) => {
                let note = Entry::Notice {
                    text: format!("Couldn't resume this conversation: {error}").into(),
                    error: true,
                };
                self.push(self.active, note, cx);
            }
        }
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).value().trim().to_string();
        if (text.is_empty() && self.pending_context.is_empty()) || self.threads.is_empty() {
            return;
        }
        let thread = &self.threads[self.active];
        let (Backend::Ready { app, .. }, Some(session)) = (&self.backend, thread.session.clone())
        else {
            let note = Entry::Notice {
                text: "This conversation isn't connected to the agent. Start a new thread.".into(),
                error: false,
            };
            self.push(self.active, note, cx);
            return;
        };
        // Attached paths ride at the top of the prompt as @references.
        let text = if self.pending_context.is_empty() {
            text
        } else {
            let refs = self
                .pending_context
                .drain(..)
                .map(|path| format!("@{path}"))
                .collect::<Vec<_>>()
                .join(" ");
            if text.is_empty() {
                refs
            } else {
                format!("{refs}\n\n{text}")
            }
        };
        self.composer
            .update(cx, |state, cx| state.set_value("", window, cx));
        // Capture the pre-turn checkpoint and submit the prompt off the UI thread
        // so pressing Enter never stalls on git status/diff or CLI setup.
        let mut open_paths = self.editor.read(cx).open_tab_paths();
        open_paths.extend(self.editor_split.read(cx).open_tab_paths());
        let workspace_dir = PathBuf::from(self.workspace_path());
        let cp_label = title_from(&text);
        let app = app.clone();
        let yolo = self.yolo;
        let active_ix = self.active;
        let provider_label = self.threads[active_ix].provider.label();
        self.threads[active_ix].running = true;
        self.checkpoint_banner_dismissed = true;
        if !matches!(
            self.threads[active_ix].entries.last(),
            Some(Entry::Thinking(_))
        ) {
            self.push(
                active_ix,
                Entry::Thinking(format!("Connecting to {provider_label}…").into()),
                cx,
            );
        }
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let cp = checkpoints::capture_checkpoint(&workspace_dir, cp_label, &open_paths);
            let res = backend::send(&app, &session, &text, yolo);
            let _ = tx.send((cp, res));
        });
        cx.spawn(async move |this, cx| {
            let Ok((cp, res)) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.checkpoints.push(cp);
                if let Err(error) = res {
                    if let Some(thread) = this.threads.get_mut(active_ix) {
                        thread.running = false;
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
        // The user message arrives as the runner's turn_start event.
    }

    /// File/folder picker for the composer's "Add context" pill; chosen paths
    /// become chips above the composer and @references on the next send.
    fn add_context(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: true,
            prompt: Some("Add context".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(chosen))) = paths.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                for path in chosen {
                    let path = path.display().to_string();
                    if !this.pending_context.contains(&path) {
                        this.pending_context.push(path);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Shows or hides the docked terminal (status-bar button, Ctrl+`). The
    /// shell starts in the active workspace and keeps running while hidden.
    fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_terminal_open(!self.terminal_open, window, cx);
    }

    /// Shows (and focuses) the docked terminal.
    pub(crate) fn open_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_terminal_open(true, window, cx);
    }

    /// Opens the terminal dock and appends a new default shell tab (`Ctrl+Shift+``).
    pub(crate) fn new_terminal_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let already_created = self.terminal.is_some();
        self.set_terminal_open(true, window, cx);
        if already_created {
            if let Some(dock) = &self.terminal {
                dock.update(cx, |d, cx| d.add_tab("auto", Some(window), cx));
            }
        }
    }

    fn set_terminal_open(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.terminal_open = open;
        if open {
            let dock = match &self.terminal {
                Some(dock) => dock.clone(),
                None => {
                    let (workspace, app) = (self.workspace_path(), self.app_handle());
                    let dock = cx.new(|cx| TerminalDock::new(workspace, app, cx));
                    self._terminal_events = Some(cx.subscribe_in(
                        &dock,
                        window,
                        |this, _, event: &TerminalEvent, window, cx| match event {
                            TerminalEvent::Close => {
                                this.terminal = None;
                                this.terminal_open = false;
                                this._terminal_events = None;
                                cx.notify();
                            }
                            TerminalEvent::OpenLocation { path, row, column } => {
                                if path.is_file() {
                                    this.open_in_editor(path.clone(), *row, *column, window, cx);
                                } else if let Some(app) = this.app_handle() {
                                    let _ = backend::open_terminal_path(&app, path, *row, *column);
                                }
                            }
                        },
                    ));
                    self.terminal = Some(dock.clone());
                    dock
                }
            };
            dock.update(cx, |d, cx| d.focus_active(window, cx));
        }
        cx.notify();
    }

    /// Opens the active workspace folder in Explorer.
    fn open_workspace_folder(&mut self, cx: &mut Context<Self>) {
        let workspace = self.workspace_path();
        if let Some(app) = self.app_handle() {
            if let Err(error) = backend::open_path(&app, &workspace) {
                if !self.threads.is_empty() {
                    let note = Entry::Notice {
                        text: error.into(),
                        error: true,
                    };
                    let active = self.active;
                    self.push(active, note, cx);
                }
            }
        }
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        let session = self
            .threads
            .get(self.active)
            .and_then(|t| t.session.clone());
        if let (Backend::Ready { app, .. }, Some(session)) = (&self.backend, session) {
            if let Err(error) = backend::stop(app, &session) {
                self.push(
                    self.active,
                    Entry::Notice {
                        text: error.into(),
                        error: true,
                    },
                    cx,
                );
            }
        }
    }

    /// Applies a tray icon click or menu choice on the UI thread.
    fn tray_command(&mut self, command: tray::Command, cx: &mut Context<Self>) {
        match command {
            tray::Command::Open => {
                tray::show_main_window();
                let handle = self.window_handle;
                let _ = handle.update(cx, |_, window, _| window.activate_window());
            }
            tray::Command::Hide => tray::hide_main_window(),
            tray::Command::Quit => cx.quit(),
        }
    }

    fn apply_agent_update(&mut self, session: String, update: Update, cx: &mut Context<Self>) {
        let Some(ix) = self
            .threads
            .iter()
            .position(|t| t.session.as_deref() == Some(session.as_str()))
        else {
            return;
        };
        match update {
            Update::TurnStart { prompt } => {
                self.threads[ix].running = true;
                if self.threads[ix].title.as_ref() == "New conversation" {
                    self.threads[ix].title = title_from(&prompt).into();
                }
                // Replace the optimistic pre-turn "Connecting…" placeholder cleanly.
                if matches!(
                    self.threads[ix].entries.last(),
                    Some(Entry::Thinking(t)) if t.starts_with("Connecting to ")
                ) {
                    let last = self.threads[ix].entries.len() - 1;
                    self.replace(ix, last, Entry::User(prompt.into()), cx);
                } else {
                    self.push(ix, Entry::User(prompt.into()), cx);
                }
            }
            Update::AssistantDelta(text) => match self.threads[ix].entries.last() {
                Some(Entry::Assistant(previous)) => {
                    let last = self.threads[ix].entries.len() - 1;
                    let mut joined = String::with_capacity(previous.len() + text.len());
                    joined.push_str(previous);
                    joined.push_str(&text);
                    self.replace(ix, last, Entry::Assistant(joined.into()), cx);
                }
                _ => self.push(ix, Entry::Assistant(text.into()), cx),
            },
            Update::Activity(text) => {
                let label = text.trim();
                if label.is_empty() {
                    return;
                }
                if matches!(self.threads[ix].entries.last(), Some(Entry::Thinking(_))) {
                    let last = self.threads[ix].entries.len() - 1;
                    self.replace(ix, last, Entry::Thinking(label.to_owned().into()), cx);
                } else {
                    self.push(ix, Entry::Thinking(label.to_owned().into()), cx);
                }
            }
            Update::Reasoning => {
                if !matches!(self.threads[ix].entries.last(), Some(Entry::Thinking(_))) {
                    self.push(ix, Entry::Thinking("Thinking".into()), cx);
                }
            }
            Update::ToolStart {
                task_id,
                name,
                detail,
            } => {
                let title = match detail {
                    Some(detail) if !detail.is_empty() => format!("{name}  {detail}"),
                    _ => name.clone(),
                };
                let row = self.threads[ix].entries.len();
                self.threads[ix].tools.insert(task_id, row);
                let entry = Entry::Tool {
                    icon: sample::tool_icon(&name),
                    title: title.into(),
                    detail: SharedString::default(),
                    state: ToolState::Running,
                };
                self.push(ix, entry, cx);
            }
            Update::ToolOutput { task_id, text } => {
                if let Some(&row) = self.threads[ix].tools.get(&task_id) {
                    if let Some(Entry::Tool {
                        icon, title, state, ..
                    }) = self.threads[ix].entries.get(row).cloned()
                    {
                        let entry = Entry::Tool {
                            icon,
                            title,
                            detail: tail_lines(&text, 6).into(),
                            state,
                        };
                        self.replace(ix, row, entry, cx);
                    }
                }
            }
            Update::ToolEnd { task_id, failed } => {
                if let Some(row) = self.threads[ix].tools.remove(&task_id) {
                    if let Some(Entry::Tool {
                        icon,
                        title,
                        detail,
                        ..
                    }) = self.threads[ix].entries.get(row).cloned()
                    {
                        let state = if failed {
                            ToolState::Failed
                        } else {
                            ToolState::Done
                        };
                        self.replace(
                            ix,
                            row,
                            Entry::Tool {
                                icon,
                                title,
                                detail,
                                state,
                            },
                            cx,
                        );
                    }
                }
            }
            Update::TurnEnd { error } => {
                self.threads[ix].running = false;
                self.threads[ix].tools.clear();
                // Nothing can still be pending once the turn is over.
                self.threads[ix].approvals = Snapshot::default();
                if let Some(error) = error {
                    self.push(
                        ix,
                        Entry::Notice {
                            text: error.into(),
                            error: true,
                        },
                        cx,
                    );
                }
                // Pull any files the agent edited on disk into unmodified tabs & Explorer.
                self.sync_disk_changes(None, cx);
                if let Some(target_ref) = self.inline_edit_pending_ref.take() {
                    self.inline_edit_diff_ready = Some(target_ref);
                }
                if let Some(cp_snapshot) = self.checkpoints.latest().cloned() {
                    let cp_id = cp_snapshot.id;
                    let (tx, rx) = futures::channel::oneshot::channel();
                    std::thread::spawn(move || {
                        let _ = tx.send(checkpoints::compute_touched_files(&cp_snapshot));
                    });
                    cx.spawn(async move |this, cx| {
                        let Ok(touched) = rx.await else {
                            return;
                        };
                        let _ = this.update(cx, |this, cx| {
                            if let Some(latest) = this.checkpoints.latest_mut() {
                                if latest.id == cp_id {
                                    latest.touched_files = touched;
                                    if !latest.touched_files.is_empty() {
                                        this.checkpoint_banner_dismissed = false;
                                    }
                                }
                            }
                            cx.notify();
                        });
                    })
                    .detach();
                }
            }
            Update::Notice(text) => self.push(
                ix,
                Entry::Notice {
                    text: text.into(),
                    error: false,
                },
                cx,
            ),
        }
        cx.notify();
    }

    /// Pending approvals/questions changed for one conversation.
    fn interactions_event(&mut self, payload: &str, cx: &mut Context<Self>) {
        let Some((session, snapshot)) = backend::decode_interactions(payload) else {
            return;
        };
        let Some(ix) = self
            .threads
            .iter()
            .position(|t| t.session.as_deref() == Some(session.as_str()))
        else {
            return;
        };
        self.threads[ix].approvals = snapshot;
        cx.notify();
    }

    /// Answers an approval request with one of its offered choices.
    fn respond_choice(&mut self, request: usize, choice: String, cx: &mut Context<Self>) {
        self.respond(request, Some(choice), Vec::new(), false, cx);
    }

    /// Sends the selected options for every question of a request.
    fn respond_answers(&mut self, request_ix: usize, cx: &mut Context<Self>) {
        let Some(request) = self
            .threads
            .get(self.active)
            .and_then(|t| t.approvals.requests.get(request_ix))
        else {
            return;
        };
        let questions = request.questions.clone();
        let answers: Vec<Answer> = questions
            .iter()
            .map(|question| Answer {
                question_id: question.id.clone(),
                selected: self.threads[self.active]
                    .selections
                    .get(&question.id)
                    .cloned()
                    .unwrap_or_default(),
                text: None,
            })
            .collect();
        let ready = questions.iter().zip(&answers).all(|(question, answer)| {
            let count = answer.selected.len();
            count >= question.min && count <= question.max && (question.multiple || count == 1)
        });
        if ready {
            self.respond(request_ix, None, answers, false, cx);
        }
    }

    fn respond(
        &mut self,
        request: usize,
        choice: Option<String>,
        answers: Vec<Answer>,
        cancel: bool,
        cx: &mut Context<Self>,
    ) {
        let thread = &self.threads[self.active];
        let Some(request) = thread.approvals.requests.get(request) else {
            return;
        };
        let decision = Decision {
            generation: thread.approvals.generation.clone(),
            id: request.id.clone(),
            revision: request.revision,
            choice_id: choice,
            feedback: None,
            answers,
            cancel,
        };
        let (Backend::Ready { app, .. }, Some(session)) = (&self.backend, thread.session.clone())
        else {
            return;
        };
        match backend::respond(app, &session, decision) {
            Ok(snapshot) => self.threads[self.active].approvals = snapshot,
            Err(error) => {
                let note = Entry::Notice {
                    text: error.into(),
                    error: true,
                };
                self.push(self.active, note, cx);
            }
        }
        cx.notify();
    }

    /// Toggles one option of a multi-select question.
    fn toggle_answer(
        &mut self,
        question: String,
        option: String,
        max: usize,
        cx: &mut Context<Self>,
    ) {
        let selected = self.threads[self.active]
            .selections
            .entry(question)
            .or_default();
        if let Some(ix) = selected.iter().position(|label| *label == option) {
            selected.remove(ix);
        } else if selected.len() < max {
            selected.push(option);
        }
        cx.notify();
    }

    /// Applies a model from the catalog to this and future conversations.
    fn choose_model(&mut self, index: usize, cx: &mut Context<Self>) {
        let provider = self.active_provider();
        let Some(catalog) = self.catalogs.get(&provider) else {
            return;
        };
        let Some(model) = catalog.models.get(index).cloned() else {
            return;
        };
        let current_reasoning = self
            .threads
            .get(self.active)
            .map(|t| t.options.reasoning.clone())
            .unwrap_or_else(|| self.options.reasoning.clone());
        let reasoning = if !current_reasoning.is_empty()
            && model.efforts.iter().any(|e| e == &current_reasoning)
        {
            current_reasoning
        } else {
            model.default_effort.clone()
        };
        let options = RunOptions {
            model: model.id.clone(),
            reasoning,
        };
        self.model_menu = false;
        self.reasoning_menu = false;
        let tab = self
            .threads
            .get(self.active)
            .and_then(|thread| thread.tab.clone());
        if let (Backend::Ready { app, .. }, Some(tab)) = (&self.backend, tab) {
            // A running turn keeps its model; the notice explains why.
            if let Err(error) = backend::configure(app, &tab, options.clone()) {
                let note = Entry::Notice {
                    text: error.into(),
                    error: true,
                };
                self.push(self.active, note, cx);
                cx.notify();
                return;
            }
        }
        // Future conversations inherit the choice only on their own provider.
        if provider == self.provider {
            self.options = options.clone();
            self.save_shell_preferences();
        }
        if let Some(thread) = self.threads.get_mut(self.active) {
            thread.options = options;
        }
        cx.notify();
    }

    /// Applies a reasoning effort level for the active model/conversation.
    fn choose_reasoning(&mut self, effort: String, cx: &mut Context<Self>) {
        let provider = self.active_provider();
        let current_model = self
            .threads
            .get(self.active)
            .map(|t| t.options.model.clone())
            .filter(|m| !m.is_empty())
            .or_else(|| {
                self.active_model_entry()
                    .map(|m| m.id.clone())
                    .filter(|m| !m.is_empty())
            })
            .unwrap_or_default();
        let options = RunOptions {
            model: current_model,
            reasoning: effort,
        };
        self.reasoning_menu = false;
        let tab = self
            .threads
            .get(self.active)
            .and_then(|thread| thread.tab.clone());
        if let (Backend::Ready { app, .. }, Some(tab)) = (&self.backend, tab) {
            if let Err(error) = backend::configure(app, &tab, options.clone()) {
                let note = Entry::Notice {
                    text: error.into(),
                    error: true,
                };
                self.push(self.active, note, cx);
                cx.notify();
                return;
            }
        }
        if provider == self.provider {
            self.options = options.clone();
            self.save_shell_preferences();
        }
        if let Some(thread) = self.threads.get_mut(self.active) {
            thread.options = options;
        }
        cx.notify();
    }

    /// Switches provider for new conversations. A conversation's provider is
    /// fixed (as in the WebView app), so picking a different one starts a
    /// fresh thread on it; picking the current one just closes the menu.
    fn choose_provider(&mut self, provider: Provider, cx: &mut Context<Self>) {
        self.provider_menu = false;
        self.reasoning_menu = false;
        self.provider = provider;
        if self
            .threads
            .get(self.active)
            .is_some_and(|t| t.provider == provider)
        {
            self.save_shell_preferences();
            cx.notify();
            return;
        }
        // Model choices don't carry across providers.
        self.options = RunOptions::default();
        self.save_shell_preferences();
        self.new_thread(cx);
        cx.notify();
    }

    /// Settings-panel provider choice: changes the default for new
    /// conversations without disturbing the visible one.
    fn set_default_provider(&mut self, provider: Provider, cx: &mut Context<Self>) {
        self.provider = provider;
        self.options = RunOptions::default();
        self.save_shell_preferences();
        self.ensure_catalog(provider, cx);
        cx.notify();
    }

    /// Open-card count for the sidebar Kanban badge.
    fn board_badge(&self) -> Option<String> {
        self.board.as_ref().map(|board| {
            board
                .cards
                .iter()
                .filter(|card| card.column != "done")
                .count()
                .to_string()
        })
    }

    /// Enabled-bot count for the sidebar Bots badge.
    fn bots_badge(&self) -> Option<String> {
        self.bots_view.as_ref().map(|view| {
            view.profiles
                .iter()
                .filter(|bot| bot.enabled)
                .count()
                .to_string()
        })
    }

    /// Note count for the sidebar Memory badge.
    fn memory_badge(&self) -> Option<String> {
        self.memory_view
            .as_ref()
            .map(|view| view.notes.len().to_string())
    }

    /// Installed extension + Velum plugin count for the sidebar badge.
    fn extensions_badge(&self) -> Option<String> {
        let count = self.installed_extensions.len() + self.velum_plugins.len();
        (count > 0).then(|| count.to_string())
    }

    /// The active model's catalog entry, falling back to the catalog's default.
    fn active_model_entry(&self) -> Option<&velum_code_lib::headless::Model> {
        let catalog = self.catalogs.get(&self.active_provider())?;
        let current = self
            .threads
            .get(self.active)
            .map(|t| t.options.model.as_str())
            .unwrap_or(self.options.model.as_str());
        if !current.is_empty() {
            if let Some(found) = catalog.models.iter().find(|m| m.id == current) {
                return Some(found);
            }
        }
        catalog
            .models
            .iter()
            .find(|m| m.is_default)
            .or_else(|| catalog.models.first())
    }

    /// Supported reasoning effort levels for the active model (empty when unsupported).
    fn active_reasoning_efforts(&self) -> Vec<String> {
        self.active_model_entry()
            .map(|m| m.efforts.clone())
            .unwrap_or_default()
    }

    /// The effective reasoning effort level shown on the composer chip.
    fn active_reasoning(&self) -> String {
        let current = self
            .threads
            .get(self.active)
            .map(|t| t.options.reasoning.as_str())
            .unwrap_or(self.options.reasoning.as_str());
        let efforts = self.active_reasoning_efforts();
        if !current.is_empty() && (efforts.is_empty() || efforts.iter().any(|e| e == current)) {
            return current.to_owned();
        }
        if let Some(model) = self.active_model_entry() {
            if !model.default_effort.is_empty() {
                return model.default_effort.clone();
            }
            if let Some(first) = model.efforts.first() {
                return first.clone();
            }
        }
        String::new()
    }

    /// The label of the active conversation's model, from the catalog.
    fn model_label(&self) -> String {
        let options = self
            .threads
            .get(self.active)
            .map(|t| &t.options)
            .unwrap_or(&self.options);
        if options.model.is_empty() {
            return "Default model".into();
        }
        match self.catalogs.get(&self.active_provider()) {
            Some(catalog) => catalog
                .models
                .iter()
                .find(|model| model.id == options.model)
                .map(|model| model.label.clone())
                .unwrap_or_else(|| options.model.clone()),
            None => options.model.clone(),
        }
    }

    fn push(&mut self, thread: usize, entry: Entry, cx: &mut Context<Self>) {
        if let Entry::Notice { text, error } = &entry {
            self.notifications.push(Notification {
                tab: self.threads[thread].tab.clone(),
                text: text.to_string(),
                error: *error,
            });
            if self.notifications.len() > 50 {
                self.notifications.drain(..self.notifications.len() - 50);
            }
        }
        self.threads[thread].entries.push(entry.clone());
        if thread == self.active {
            self.transcript
                .update(cx, |t, cx| t.append(vec![entry], cx));
        }
    }

    fn replace(&mut self, thread: usize, row: usize, entry: Entry, cx: &mut Context<Self>) {
        self.threads[thread].entries[row] = entry.clone();
        if thread == self.active {
            self.transcript
                .update(cx, |t, cx| t.replace(row, entry, cx));
        }
    }

    fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.active = ix;
        if self.view == ViewKind::Editor {
            // Keep the code editor open and surface the selected thread in the
            // docked agent panel.
            self.agent_dock_open = true;
        } else {
            self.view = ViewKind::Chat;
        }
        let entries = self.threads[ix].entries.clone();
        self.transcript
            .update(cx, |t, cx| t.set_entries(entries, cx));
        let provider = self.active_provider();
        self.ensure_catalog(provider, cx);
        self.sync_workspace_views(cx);
        cx.notify();
    }

    /// Resolves the active workspace's git branch for the title bar.
    fn load_branch(&mut self, cx: &mut Context<Self>) {
        let workspace = self.workspace_path();
        let (branch_tx, branch_rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let mut cmd = std::process::Command::new("git");
            cmd.args([
                "--no-optional-locks",
                "-C",
                &workspace,
                "branch",
                "--show-current",
            ])
            .stdin(std::process::Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000);
            }
            let branch = cmd
                .output()
                .ok()
                .filter(|out| out.status.success())
                .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
                .unwrap_or_default();
            let _ = branch_tx.send(branch);
        });
        cx.spawn(async move |this, cx| {
            let Ok(branch) = branch_rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.branch = branch;
                cx.notify();
            });
        })
        .detach();
    }

    /// Removes the active conversation from the shell, stopping its turn.
    fn close_thread(&mut self, cx: &mut Context<Self>) {
        self.more_menu = false;
        if self.threads.is_empty() {
            return;
        }
        self.stop(cx);
        self.threads.remove(self.active);
        if self.threads.is_empty() {
            self.new_thread(cx);
        } else {
            let next = self.active.min(self.threads.len() - 1);
            self.select(next, cx);
        }
        cx.notify();
    }

    fn title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let title: SharedString = if self.view == ViewKind::Editor {
            if let Some(status) = self.active_editor().read(cx).active_status(cx) {
                let name = status
                    .path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("Untitled");
                if status.dirty {
                    format!("{name} •").into()
                } else {
                    name.to_owned().into()
                }
            } else {
                self.threads
                    .get(self.active)
                    .map(|thread| thread.title.clone())
                    .unwrap_or_else(|| "Velum Code".into())
            }
        } else {
            self.threads
                .get(self.active)
                .map(|thread| thread.title.clone())
                .unwrap_or_else(|| "Velum Code".into())
        };
        let project = self
            .workspace_path()
            .trim_end_matches(['\\', '/'])
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or_default()
            .to_owned();
        let errors = self.notifications.iter().filter(|note| note.error).count();
        TitleBar::new()
            .bg(c::surface())
            .border_b_1()
            .border_color(c::border())
            .child(
                h_flex()
                    .gap_1()
                    .text_sm()
                    .child(
                        chip(
                            "velum-mark",
                            IconName::Bot,
                            "Velum Code".into(),
                            c::accent(),
                        )
                        .cursor_pointer()
                        .on_click(
                            cx.listener(|this, _, _, cx| this.show_view(ViewKind::Editor, cx)),
                        ),
                    )
                    .child(div().text_color(c::text_placeholder()).child("/"))
                    .child(
                        chip_button("project", project)
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_workspace_menu(cx))),
                    )
                    .child(
                        icon_button(
                            "open-folder-os",
                            IconName::ExternalLink,
                            "Reveal project folder in Explorer",
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.open_workspace_folder(cx))),
                    )
                    .when(!self.branch.is_empty(), |d| {
                        d.child(
                            chip(
                                "branch",
                                IconName::Github,
                                self.branch.clone(),
                                c::text_muted(),
                            )
                            .cursor_pointer()
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.gojo_menu_open = false;
                                    this.toggle_branch_menu(window, cx);
                                },
                            )),
                        )
                    })
                    .when(self.has_gojo_support(), |d| {
                        d.child(
                            chip(
                                "gojo-chip",
                                IconName::RefreshCw,
                                if self.gojo_busy {
                                    "Gojo…".into()
                                } else {
                                    "Gojo".into()
                                },
                                c::accent(),
                            )
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.gojo_menu_open = !this.gojo_menu_open;
                                this.branch_menu_open = false;
                                this.palette_open = false;
                                this.quick_open_open = false;
                                this.symbol_picker_open = false;
                                cx.notify();
                            })),
                        )
                    })
                    .when_some(
                        match &self.update_state {
                            updater::UpdateState::Available(info) => {
                                Some((format!("Update v{}", info.version), c::green()))
                            }
                            updater::UpdateState::Downloading { version } => {
                                Some((format!("Downloading v{version}…"), c::accent()))
                            }
                            updater::UpdateState::Installing { version } => {
                                Some((format!("Installing v{version}…"), c::accent()))
                            }
                            _ => None,
                        },
                        |d, (label, color)| {
                            d.child(
                                chip("update-chip", IconName::ArrowDown, label, color)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.open_view(ViewKind::Settings, cx);
                                    })),
                            )
                        },
                    )
                    .child(div().pl_3().text_color(c::text_placeholder()).child(title)),
            )
            .child(
                h_flex()
                    .gap_1()
                    .pr_2()
                    .on_mouse_down(MouseButton::Left, |_, window, _| {
                        window.prevent_default();
                    })
                    .child(
                        icon_button(
                            "quick-open-btn",
                            IconName::FileText,
                            "Quick Open File (Ctrl+P)",
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_quick_file(window, cx);
                        })),
                    )
                    .child(
                        icon_button("search", IconName::Search, "Command palette (Ctrl+Shift+P)")
                            .on_click(cx.listener(|this, _, window, cx| {
                                let opening = !this.palette_open;
                                this.close_all_overlays(window, cx);
                                this.palette_open = opening;
                                this.modal_selected_index = 0;
                                if this.palette_open {
                                    this.palette_query.update(cx, |s, cx| s.focus(window, cx));
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        icon_button(
                            "toggle-split-editor-btn",
                            IconName::Frame,
                            "Toggle Split Editor Pane (Ctrl+\\)",
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_split_editor(window, cx);
                        })),
                    )
                    .child(
                        icon_button(
                            "toggle-preview-btn",
                            IconName::Globe,
                            "Toggle Split Preview — Web / Image / Markdown (Ctrl+Shift+V)",
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_preview(window, cx);
                        })),
                    )
                    .child(
                        icon_button(
                            "toggle-agent-dock",
                            IconName::PanelRight,
                            "Toggle Agent Panel (Ctrl+Shift+A)",
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_agent_dock(cx))),
                    )
                    .child(
                        icon_button(
                            "bell",
                            IconName::Bell,
                            if errors > 0 {
                                "Notifications — errors waiting"
                            } else {
                                "Notifications"
                            },
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.notifications_open = !this.notifications_open;
                            this.palette_open = false;
                            cx.notify();
                        })),
                    )
                    .child(
                        div()
                            .id("avatar")
                            .size(px(22.))
                            .rounded_full()
                            .bg(c::purple())
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .font_semibold()
                            .text_color(c::bg())
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, |_, window, _| {
                                window.prevent_default();
                            })
                            .on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.open_view(ViewKind::Settings, cx)
                                }),
                            )
                            .child("C"),
                    ),
            )
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mode = self.sidebar_mode;
        let tab_btn = |id: &'static str, icon: IconName, label: &'static str, active: bool| {
            h_flex()
                .id(id)
                .flex_1()
                .h(px(24.))
                .justify_center()
                .gap_1()
                .rounded_md()
                .text_xs()
                .font_semibold()
                .cursor_pointer()
                .when(active, |d| {
                    d.bg(c::element_selected()).text_color(c::text())
                })
                .when(!active, |d| {
                    d.text_color(c::text_muted())
                        .hover(|s| s.bg(c::element_hover()).text_color(c::text()))
                })
                .child(Icon::new(icon).xsmall())
                .child(label)
        };
        v_flex()
            .size_full()
            .bg(c::surface())
            .child(
                h_flex()
                    .h(px(34.))
                    .px_1p5()
                    .gap_1()
                    .flex_none()
                    .border_b_1()
                    .border_color(c::border())
                    .child(
                        tab_btn(
                            "sidebar-tab-files",
                            IconName::Folder,
                            "Files",
                            mode == SidebarMode::Files,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.sidebar_mode = SidebarMode::Files;
                            this.save_shell_preferences();
                            cx.notify();
                        })),
                    )
                    .child(
                        tab_btn(
                            "sidebar-tab-search",
                            IconName::Search,
                            "Search",
                            mode == SidebarMode::Search,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_workspace_search(window, cx);
                        })),
                    )
                    .child(
                        tab_btn(
                            "sidebar-tab-threads",
                            IconName::Bot,
                            "Threads",
                            mode == SidebarMode::Threads,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.sidebar_mode = SidebarMode::Threads;
                            this.save_shell_preferences();
                            cx.notify();
                        })),
                    )
                    .child(
                        icon_button("new-thread", IconName::Plus, "New agent thread").on_click(
                            cx.listener(|this, _, window, cx| {
                                if this.view != ViewKind::Chat {
                                    this.agent_dock_open = true;
                                }
                                this.new_thread(cx);
                                this.composer.update(cx, |s, cx| s.focus(window, cx));
                            }),
                        ),
                    ),
            )
            .child(match mode {
                SidebarMode::Files => div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(self.explorer.clone())
                    .into_any_element(),
                SidebarMode::Search => div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(self.search_panel.clone())
                    .into_any_element(),
                SidebarMode::Threads => v_flex()
                    .id("thread-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_1p5()
                    .gap_0p5()
                    .children(self.threads.iter().enumerate().map(|(ix, t)| {
                        let active = ix == self.active;
                        v_flex()
                            .id(("thread", ix))
                            .px_2()
                            .py_1p5()
                            .gap_0p5()
                            .rounded_md()
                            .cursor_pointer()
                            .when(active, |d| d.bg(c::element_selected()))
                            .when(!active, |d| d.hover(|s| s.bg(c::element_hover())))
                            .on_click(cx.listener(move |this, _, _, cx| this.select(ix, cx)))
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(if t.running {
                                        pulse_dot(("thread-dot", ix), c::accent())
                                            .into_any_element()
                                    } else {
                                        dot(c::text_placeholder()).into_any_element()
                                    })
                                    .child(
                                        div()
                                            .flex_1()
                                            .truncate()
                                            .text_sm()
                                            .text_color(if active {
                                                c::text()
                                            } else {
                                                c::text_muted()
                                            })
                                            .child(t.title.clone()),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .pl(px(15.))
                                    .gap_1()
                                    .text_xs()
                                    .text_color(c::text_placeholder())
                                    .child(t.bot.clone())
                                    .child("·")
                                    .child(t.when.clone()),
                            )
                    }))
                    .children(self.history_section(cx))
                    .into_any_element(),
            })
            .child(
                v_flex()
                    .p_1p5()
                    .gap_0p5()
                    .border_t_1()
                    .border_color(c::border())
                    .child(
                        nav_row(
                            "nav-editor",
                            IconName::FileText,
                            "Editor",
                            None,
                            self.view == ViewKind::Editor,
                        )
                        .on_click(
                            cx.listener(|this, _, _, cx| this.show_view(ViewKind::Editor, cx)),
                        ),
                    )
                    .child(
                        nav_row(
                            "nav-diff",
                            IconName::Replace,
                            "Git Diff",
                            None,
                            self.view == ViewKind::Diff,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.open_view(ViewKind::Diff, cx))),
                    )
                    .child(
                        nav_row(
                            "kanban",
                            IconName::LayoutDashboard,
                            "Kanban",
                            self.board_badge(),
                            self.view == ViewKind::Kanban,
                        )
                        .on_click(
                            cx.listener(|this, _, _, cx| this.open_view(ViewKind::Kanban, cx)),
                        ),
                    )
                    .child(
                        nav_row(
                            "bots",
                            IconName::Bot,
                            "Bots",
                            self.bots_badge(),
                            self.view == ViewKind::Bots,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.open_view(ViewKind::Bots, cx))),
                    )
                    .child(
                        nav_row(
                            "memory",
                            IconName::BookOpen,
                            "Memory",
                            self.memory_badge(),
                            self.view == ViewKind::Memory,
                        )
                        .on_click(
                            cx.listener(|this, _, _, cx| this.open_view(ViewKind::Memory, cx)),
                        ),
                    )
                    .child(
                        nav_row(
                            "extensions",
                            IconName::Globe,
                            "Extensions",
                            self.extensions_badge(),
                            self.view == ViewKind::Extensions,
                        )
                        .on_click(
                            cx.listener(|this, _, _, cx| this.open_view(ViewKind::Extensions, cx)),
                        ),
                    )
                    .child(
                        nav_row(
                            "settings",
                            IconName::Settings,
                            "Settings",
                            None,
                            self.view == ViewKind::Settings,
                        )
                        .on_click(
                            cx.listener(|this, _, _, cx| this.open_view(ViewKind::Settings, cx)),
                        ),
                    ),
            )
    }

    /// Saved conversations from earlier sessions, below the live threads.
    fn history_section(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let open: std::collections::HashSet<&str> = self
            .threads
            .iter()
            .filter_map(|t| t.tab.as_deref())
            .collect();
        let rows: Vec<AnyElement> = self
            .history
            .iter()
            .filter(|saved| !open.contains(saved.tab.as_str()))
            .take(30)
            .map(|saved| {
                let tab = saved.tab.clone();
                let folder = saved
                    .workspace
                    .trim_end_matches(['\\', '/'])
                    .rsplit(['\\', '/'])
                    .next()
                    .unwrap_or_default()
                    .to_owned();
                v_flex()
                    .id((ElementId::from("history"), tab.clone()))
                    .px_2()
                    .py_1p5()
                    .gap_0p5()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|s| s.bg(c::element_hover()))
                    .on_click(cx.listener(move |this, _, _, cx| this.resume(tab.clone(), cx)))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Icon::new(IconName::Inbox)
                                    .xsmall()
                                    .text_color(c::text_placeholder()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .truncate()
                                    .text_sm()
                                    .text_color(c::text_muted())
                                    .child(saved.title.clone()),
                            ),
                    )
                    .child(
                        h_flex()
                            .pl(px(22.))
                            .gap_1()
                            .text_xs()
                            .text_color(c::text_placeholder())
                            .child(folder)
                            .child("·")
                            .child(relative_time(saved.modified)),
                    )
                    .into_any_element()
            })
            .collect();
        if rows.is_empty() {
            return rows;
        }
        let mut section = vec![h_flex()
            .pt_2()
            .pb_1()
            .px_2()
            .child(
                div()
                    .text_xs()
                    .font_semibold()
                    .text_color(c::text_placeholder())
                    .child("HISTORY"),
            )
            .into_any_element()];
        section.extend(rows);
        section
    }

    fn agent_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let thread = self.threads.get(self.active);
        let title = thread
            .map(|t| t.title.clone())
            .unwrap_or_else(|| "Velum Code".into());
        let running = thread.is_some_and(|t| t.running);
        h_flex()
            .h(px(34.))
            .px_3()
            .gap_2()
            .flex_none()
            .bg(c::bg())
            .border_b_1()
            .border_color(c::border())
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .text_sm()
                    .font_medium()
                    .child(title),
            )
            .when(running, |d| {
                d.child(
                    h_flex()
                        .gap_1()
                        .text_xs()
                        .text_color(c::accent())
                        .child(spinner("toolbar-working", c::accent()))
                        .child("Working"),
                )
                .child(
                    Button::new("stop")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Square)
                        .label("Stop")
                        .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
                )
            })
            .child(
                icon_button("history", IconName::Inbox, "Threads & History").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.sidebar_open = true;
                        this.sidebar_mode = SidebarMode::Threads;
                        this.save_shell_preferences();
                        cx.notify();
                    },
                )),
            )
            .child(
                icon_button(
                    "expand-agent",
                    if self.view == ViewKind::Chat {
                        IconName::Minimize
                    } else {
                        IconName::Maximize
                    },
                    if self.view == ViewKind::Chat {
                        "Dock Agent beside Editor"
                    } else {
                        "Maximize Agent Chat"
                    },
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.view == ViewKind::Chat {
                        this.view = ViewKind::Editor;
                        this.agent_dock_open = true;
                    } else {
                        this.view = ViewKind::Chat;
                    }
                    cx.notify();
                })),
            )
            .child(
                icon_button("more", IconName::Ellipsis, "More").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.more_menu = !this.more_menu;
                        cx.notify();
                    },
                )),
            )
    }

    /// The provider list, shown above the composer while open.
    fn provider_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.provider_menu {
            return div().into_any_element();
        }
        let current = self.active_provider();
        let mut rows: Vec<AnyElement> = vec![menu_note(
            "Choosing a different provider starts a new conversation.".into(),
        )];
        match &self.provider_list {
            None => rows.push(menu_note("Checking installed providers…".into())),
            Some(list) => rows.extend(list.iter().enumerate().map(|(ix, info)| {
                let provider = info.id;
                let selected = provider == current;
                let subtitle = if info.installed {
                    provider.command().to_owned()
                } else {
                    format!("{} · CLI not installed", provider.command())
                };
                h_flex()
                    .id(("provider-choice", ix))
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
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(if info.installed {
                                        c::text()
                                    } else {
                                        c::text_muted()
                                    })
                                    .child(provider.label()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(c::text_placeholder())
                                    .child(subtitle),
                            ),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.choose_provider(provider, cx)))
                    .into_any_element()
            })),
        }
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
                    .children(rows),
            )
            .into_any_element()
    }

    /// The model catalog, shown above the composer while open.
    fn model_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.model_menu {
            return div().into_any_element();
        }
        let current = self
            .threads
            .get(self.active)
            .map(|t| t.options.model.clone())
            .unwrap_or_default();
        let rows: Vec<AnyElement> = match self.catalogs.get(&self.active_provider()) {
            None => vec![menu_note("Loading models…".into())],
            Some(catalog) if catalog.models.is_empty() => {
                vec![menu_note(catalog.notice.clone().unwrap_or_else(|| {
                    "The provider reported no models.".into()
                }))]
            }
            Some(catalog) => catalog
                .models
                .iter()
                .enumerate()
                .map(|(ix, model)| {
                    let selected = model.id == current || (current.is_empty() && model.is_default);
                    let description = if model.description.is_empty() {
                        model.efforts.join(", ")
                    } else {
                        model.description.clone()
                    };
                    h_flex()
                        .id(("model-choice", ix))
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
                                IconName::Cpu
                            })
                            .xsmall()
                            .text_color(if selected {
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
                                        .child(model.label.clone()),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_xs()
                                        .text_color(c::text_placeholder())
                                        .child(description),
                                ),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.choose_model(ix, cx)))
                        .into_any_element()
                })
                .collect(),
        };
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
                    .children(rows),
            )
            .into_any_element()
    }

    /// Reasoning effort picker, shown above the composer while open.
    fn reasoning_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.reasoning_menu {
            return div().into_any_element();
        }
        let efforts = self.active_reasoning_efforts();
        let active = self.active_reasoning();
        let mut rows: Vec<AnyElement> = vec![menu_note(format!(
            "Reasoning effort for {}",
            self.model_label()
        ))];
        if efforts.is_empty() {
            rows.push(menu_note(
                "This model does not expose configurable reasoning effort.".into(),
            ));
        } else {
            for (ix, effort) in efforts.into_iter().enumerate() {
                let selected = effort == active;
                let choice = effort.clone();
                rows.push(
                    h_flex()
                        .id(("reasoning-choice", ix))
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
                                IconName::Settings2
                            })
                            .xsmall()
                            .text_color(if selected {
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
                                        .child(reasoning_label(&effort)),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_xs()
                                        .text_color(c::text_placeholder())
                                        .child(reasoning_description(&effort)),
                                ),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.choose_reasoning(choice.clone(), cx)
                        }))
                        .into_any_element(),
                );
            }
        }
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
                    .children(rows),
            )
            .into_any_element()
    }

    /// Tool approvals and agent questions waiting on this conversation.
    fn approval_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(thread) = self.threads.get(self.active) else {
            return div().into_any_element();
        };
        let pending: Vec<(usize, Request)> = thread
            .approvals
            .requests
            .iter()
            .enumerate()
            .filter(|(_, request)| matches!(request.status.as_str(), "pending" | "submitting"))
            .map(|(ix, request)| (ix, request.clone()))
            .collect();
        if pending.is_empty() {
            return div().into_any_element();
        }
        div()
            .flex_none()
            .bg(c::bg())
            .px_6()
            .pb_2()
            .flex()
            .justify_center()
            .child(
                v_flex().w_full().max_w(px(CONTENT_WIDTH)).gap_2().children(
                    pending
                        .into_iter()
                        .map(|(ix, request)| self.request_card(ix, request, cx)),
                ),
            )
            .into_any_element()
    }

    /// One approval or question card with its answer buttons.
    fn request_card(&self, ix: usize, request: Request, cx: &mut Context<Self>) -> AnyElement {
        let details: String = request.details.chars().take(1500).collect();
        let mut card = v_flex()
            .rounded_lg()
            .border_1()
            .border_color(c::yellow())
            .bg(c::surface())
            .shadow_md()
            .p_3()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Icon::new(if request.kind == "question" {
                            KitIcon::MessageCircle
                        } else {
                            KitIcon::Shield
                        })
                        .small()
                        .text_color(c::yellow()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .font_semibold()
                            .child(request.title.clone()),
                    )
                    .when(!request.tool.is_empty(), |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(c::text_muted())
                                .child(request.tool.clone()),
                        )
                    }),
            )
            .when(!details.is_empty(), |d| {
                d.child(
                    div()
                        .max_h(px(170.))
                        .overflow_hidden()
                        .rounded_md()
                        .bg(c::editor_dark())
                        .p_2()
                        .font_family(MONO)
                        .text_xs()
                        .text_color(c::text_muted())
                        .child(details),
                )
            });
        if request.status != "pending" {
            // The decision is on its way to the provider; nothing left to click.
            card = card.child(
                h_flex()
                    .gap_1p5()
                    .text_xs()
                    .text_color(c::text_placeholder())
                    .child(spinner(("request-wait", ix), c::text_placeholder()))
                    .child("Waiting for confirmation…"),
            );
        } else if request.kind == "approval" {
            card = card.child(h_flex().flex_wrap().gap_2().children(
                request.choices.iter().enumerate().map(|(ci, choice)| {
                    let id = choice.id.clone();
                    let primary =
                        choice.rule.is_none() && matches!(choice.scope.as_str(), "once" | "turn");
                    request_button(("choice", ix * 100 + ci), choice.label.clone(), primary)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.respond_choice(ix, id.clone(), cx)
                        }))
                }),
            ));
        } else {
            let selections = &self.threads[self.active].selections;
            for (qi, question) in request.questions.iter().enumerate() {
                card = card.child(
                    div()
                        .text_sm()
                        .text_color(c::text())
                        .child(question.question.clone()),
                );
                if !question.options.is_empty() {
                    card = card.child(h_flex().flex_wrap().gap_2().children(
                        question.options.iter().enumerate().map(|(oi, option)| {
                            let question_id = question.id.clone();
                            let label = option.label.clone();
                            let max = question.max;
                            let selected = selections
                                .get(&question_id)
                                .is_some_and(|chosen| chosen.contains(&label));
                            request_button(
                                ("option", ix * 1000 + qi * 100 + oi),
                                option.label.clone(),
                                selected,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.toggle_answer(question_id.clone(), label.clone(), max, cx)
                                },
                            ))
                        }),
                    ));
                } else if question.free_text {
                    card = card.child(div().text_xs().text_color(c::text_placeholder()).child(
                        "Free-text answers aren't available in this shell yet; decline and ask in the composer.",
                    ));
                }
            }
            card = card.child(
                h_flex()
                    .gap_2()
                    .child(
                        request_button(("decline", ix), "Decline".into(), false).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.respond(ix, None, Vec::new(), true, cx)
                            }),
                        ),
                    )
                    .child(
                        request_button(("answers", ix), "Send answers".into(), true).on_click(
                            cx.listener(move |this, _, _, cx| this.respond_answers(ix, cx)),
                        ),
                    ),
            );
        }
        card.into_any_element()
    }

    fn composer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex_none()
            .bg(c::bg())
            .px_6()
            .pb_3()
            .pt_1()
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
                    .child(
                        div()
                            .px_1()
                            .pt_1()
                            .child(Textarea::new(&self.composer).appearance(false)),
                    )
                    .when(!self.pending_context.is_empty(), |d| {
                        d.child(h_flex().flex_wrap().px_2().pb_1().gap_1().children(
                            self.pending_context.iter().enumerate().map(|(ix, path)| {
                                let name = path
                                    .trim_end_matches(['\\', '/'])
                                    .rsplit(['\\', '/'])
                                    .next()
                                    .unwrap_or_default()
                                    .to_owned();
                                h_flex()
                                    .id(("context-chip", ix))
                                    .gap_1()
                                    .px_1p5()
                                    .h(px(20.))
                                    .rounded_full()
                                    .bg(c::element())
                                    .text_xs()
                                    .text_color(c::text_muted())
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c::element_hover()))
                                    .child(Icon::new(IconName::FileText).xsmall())
                                    .child(name)
                                    .child(Icon::new(KitIcon::X).xsmall())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.pending_context.remove(ix);
                                        cx.notify();
                                    }))
                            }),
                        ))
                    })
                    .child(
                        h_flex()
                            .px_2()
                            .pb_2()
                            .gap_1()
                            .child(
                                pill("context", IconName::Plus, "Add context")
                                    .on_click(cx.listener(|this, _, _, cx| this.add_context(cx))),
                            )
                            .child(
                                h_flex()
                                    .id("approval-mode")
                                    .gap_1()
                                    .px_2()
                                    .h(px(24.))
                                    .rounded_md()
                                    .text_xs()
                                    .cursor_pointer()
                                    .text_color(if self.yolo {
                                        c::yellow()
                                    } else {
                                        c::text_muted()
                                    })
                                    .hover(|s| s.bg(c::element_hover()))
                                    .child(Icon::new(IconName::Settings2).xsmall())
                                    .child(if self.yolo {
                                        "Auto-approve tools"
                                    } else {
                                        "Ask before tools"
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.yolo = !this.yolo;
                                        this.save_shell_preferences();
                                        cx.notify();
                                    })),
                            )
                            .child(div().flex_1())
                            .child(
                                h_flex()
                                    .id("provider")
                                    .gap_1()
                                    .px_2()
                                    .h(px(24.))
                                    .rounded_md()
                                    .text_xs()
                                    .text_color(if self.provider_menu {
                                        c::text()
                                    } else {
                                        c::text_muted()
                                    })
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c::element_hover()))
                                    .child(Icon::new(IconName::Bot).xsmall())
                                    .child(self.active_provider().label())
                                    .child(Icon::new(IconName::ChevronDown).xsmall())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.provider_menu = !this.provider_menu;
                                        this.model_menu = false;
                                        this.reasoning_menu = false;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                h_flex()
                                    .id("model")
                                    .gap_1()
                                    .px_2()
                                    .h(px(24.))
                                    .rounded_md()
                                    .text_xs()
                                    .text_color(if self.model_menu {
                                        c::text()
                                    } else {
                                        c::text_muted()
                                    })
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c::element_hover()))
                                    .child(Icon::new(IconName::Cpu).xsmall())
                                    .child(self.model_label())
                                    .child(Icon::new(IconName::ChevronDown).xsmall())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.model_menu = !this.model_menu;
                                        this.provider_menu = false;
                                        this.reasoning_menu = false;
                                        cx.notify();
                                    })),
                            )
                            .when(!self.active_reasoning_efforts().is_empty(), |row| {
                                let effort = self.active_reasoning();
                                row.child(
                                    h_flex()
                                        .id("reasoning")
                                        .gap_1()
                                        .px_2()
                                        .h(px(24.))
                                        .rounded_md()
                                        .text_xs()
                                        .text_color(if self.reasoning_menu {
                                            c::accent()
                                        } else {
                                            c::text_muted()
                                        })
                                        .cursor_pointer()
                                        .hover(|s| s.bg(c::element_hover()))
                                        .child(Icon::new(IconName::Settings2).xsmall())
                                        .child(reasoning_label(&effort))
                                        .child(Icon::new(IconName::ChevronDown).xsmall())
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.reasoning_menu = !this.reasoning_menu;
                                            this.provider_menu = false;
                                            this.model_menu = false;
                                            cx.notify();
                                        })),
                                )
                            })
                            .child(
                                Button::new("send")
                                    .primary()
                                    .small()
                                    .icon(IconName::ArrowUp)
                                    .tooltip("Send")
                                    .on_click(
                                        cx.listener(|this, _, window, cx| this.send(window, cx)),
                                    ),
                            ),
                    ),
            )
    }

    fn agent_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .size_full()
            .bg(c::bg())
            .child(self.agent_toolbar(cx))
            .child(self.more_menu_panel(cx))
            .child(
                self.transcript
                    .clone()
                    .cached(StyleRefinement::default().flex_1().min_h_0().w_full()),
            )
            .child(self.approval_panel(cx))
            .child(self.provider_menu(cx))
            .child(self.model_menu(cx))
            .child(self.reasoning_menu(cx))
            .child(self.composer(cx))
            .into_any_element()
    }

    fn status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let editor_status = self.active_editor().read(cx).active_status(cx);
        h_flex()
            .h(px(26.))
            .flex_none()
            .px_2()
            .gap_3()
            .bg(c::surface())
            .border_t_1()
            .border_color(c::border())
            .text_xs()
            .text_color(c::text_muted())
            .child(
                icon_button(
                    "toggle-sidebar",
                    IconName::PanelLeft,
                    "Toggle Explorer (Ctrl+B)",
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.sidebar_open = !this.sidebar_open;
                    this.save_shell_preferences();
                    cx.notify();
                })),
            )
            .child(
                icon_button(
                    "terminal",
                    IconName::SquareTerminal,
                    "Toggle terminal (Ctrl+`)",
                )
                .on_click(cx.listener(|this, _, window, cx| this.toggle_terminal(window, cx))),
            )
            .child({
                let thread_errors = self
                    .threads
                    .get(self.active)
                    .map(|t| {
                        t.entries
                            .iter()
                            .filter(|e| matches!(e, Entry::Notice { error: true, .. }))
                            .count()
                    })
                    .unwrap_or(0);
                let errors = thread_errors + self.lsp_errors;
                let warnings = self.lsp_warnings;
                let (icon, color, label) = if errors == 0 && warnings == 0 {
                    (IconName::CircleCheck, c::green(), "No problems".to_string())
                } else if errors > 0 && warnings > 0 {
                    (
                        IconName::CircleX,
                        c::red(),
                        format!(
                            "{errors} err{} · {warnings} warn{}",
                            if errors == 1 { "" } else { "s" },
                            if warnings == 1 { "" } else { "s" }
                        ),
                    )
                } else if errors > 0 {
                    (
                        IconName::CircleX,
                        c::red(),
                        format!("{errors} error{}", if errors == 1 { "" } else { "s" }),
                    )
                } else {
                    (
                        IconName::TriangleAlert,
                        c::yellow(),
                        format!("{warnings} warning{}", if warnings == 1 { "" } else { "s" }),
                    )
                };
                h_flex()
                    .id("problems")
                    .gap_1()
                    .cursor_pointer()
                    .hover(|s| s.text_color(c::text()))
                    .child(Icon::new(icon).xsmall().text_color(color))
                    .child(label)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.notifications_open = !this.notifications_open;
                        this.palette_open = false;
                        this.quick_open_open = false;
                        cx.notify();
                    }))
            })
            .child(div().flex_1())
            .when_some(editor_status, |d, status| {
                d.child(
                    div()
                        .text_color(c::text_muted())
                        .child(format!("Ln {}, Col {}", status.line, status.column)),
                )
                .child(
                    div()
                        .id("status-wrap")
                        .px_1()
                        .rounded_sm()
                        .cursor_pointer()
                        .text_color(if self.soft_wrap {
                            c::accent()
                        } else {
                            c::text_placeholder()
                        })
                        .hover(|s| s.bg(c::element_hover()).text_color(c::text()))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_soft_wrap(window, cx);
                        }))
                        .child(if self.soft_wrap { "Wrap" } else { "NoWrap" }),
                )
                .child(
                    div()
                        .text_color(c::text_placeholder())
                        .child(status.line_ending),
                )
                .child(
                    h_flex()
                        .id("status-language")
                        .gap_1()
                        .px_1p5()
                        .h(px(20.))
                        .rounded_sm()
                        .cursor_pointer()
                        .hover(|s| s.bg(c::element_hover()).text_color(c::text()))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.view = ViewKind::Editor;
                            this.active_editor()
                                .update(cx, |e, cx| e.toggle_language_picker(cx));
                            cx.notify();
                        }))
                        .child(dot(status.language.hsla()))
                        .child(status.language.label),
                )
            })
            .child(match &self.backend {
                Backend::Starting => h_flex()
                    .gap_1p5()
                    .child(pulse_dot("backend-starting", c::accent()))
                    .child("Starting agent backend…"),
                Backend::Ready { .. } => h_flex()
                    .gap_1p5()
                    .child(dot(c::green()))
                    .child(format!("Velum runner · {}", self.active_provider().label())),
                Backend::Failed(error) => h_flex()
                    .gap_1p5()
                    .text_color(c::red())
                    .child(dot(c::red()))
                    .child(error.clone()),
            })
            .child(
                icon_button(
                    "status-agent-dock",
                    IconName::PanelRight,
                    "Toggle Agent Panel (Ctrl+Shift+A)",
                )
                .on_click(cx.listener(|this, _, _, cx| this.toggle_agent_dock(cx))),
            )
            .child(
                icon_button("status-bell", IconName::Bell, "Notifications").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.notifications_open = !this.notifications_open;
                        this.palette_open = false;
                        this.quick_open_open = false;
                        cx.notify();
                    },
                )),
            )
    }
}

impl Render for Workspace {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let preview_obscured = !self.preview_open
            || self.view != ViewKind::Editor
            || self.palette_open
            || self.quick_open_open
            || self.symbol_picker_open
            || self.branch_menu_open
            || self.gojo_menu_open
            || self.inline_edit_open
            || self.goto_line_open
            || self.quick_fix_open
            || self.workspace_menu_open
            || self.notifications_open;
        self.preview
            .update(cx, |p, cx| p.set_obscured(preview_obscured, cx));

        let center: AnyElement = match self.view {
            ViewKind::Editor => {
                let split = h_resizable("editor-preview-split")
                    .child(
                        resizable_panel()
                            .size_range(px(240.)..Pixels::MAX)
                            .child(self.editor.clone()),
                    )
                    .child(
                        resizable_panel()
                            .size(px(460.))
                            .size_range(px(240.)..Pixels::MAX)
                            .visible(self.editor_split_open)
                            .child(self.editor_split.clone()),
                    )
                    .child(
                        resizable_panel()
                            .size(px(460.))
                            .size_range(px(260.)..Pixels::MAX)
                            .visible(self.preview_open)
                            .child(self.preview.clone()),
                    );
                let diff_banner = self.inline_edit_diff_banner(cx);
                let cp_banner = self.checkpoint_review_banner(cx);
                let tc_banner = self.toolchain_banner(cx);
                if diff_banner.is_some() || cp_banner.is_some() || tc_banner.is_some() {
                    v_flex()
                        .size_full()
                        .when_some(diff_banner, |d, b| d.child(b))
                        .when_some(cp_banner, |d, b| d.child(b))
                        .when_some(tc_banner, |d, b| d.child(b))
                        .child(div().flex_1().min_h_0().w_full().child(split))
                        .into_any_element()
                } else {
                    split.into_any_element()
                }
            }
            ViewKind::Diff => div()
                .size_full()
                .child(self.diff_panel.clone())
                .into_any_element(),
            ViewKind::Chat => self.agent_panel(cx),
            ViewKind::Kanban => v_flex()
                .size_full()
                .child(self.kanban_panel(cx))
                .into_any_element(),
            ViewKind::Bots => v_flex()
                .size_full()
                .child(self.bots_panel(cx))
                .into_any_element(),
            ViewKind::Memory => v_flex()
                .size_full()
                .child(self.memory_panel(cx))
                .into_any_element(),
            ViewKind::Extensions => v_flex()
                .size_full()
                .child(self.extensions_panel(cx))
                .into_any_element(),
            ViewKind::Settings => v_flex()
                .size_full()
                .child(self.settings_panel(cx))
                .into_any_element(),
        };
        let show_agent_dock = self.agent_dock_open && self.view != ViewKind::Chat;
        let terminal = self.terminal.clone().filter(|_| self.terminal_open);

        let main_row = h_resizable("workspace-h-split")
            .child(
                resizable_panel()
                    .size(px(250.))
                    .size_range(px(180.)..px(480.))
                    .fixed()
                    .visible(self.sidebar_open)
                    .child(self.sidebar(cx)),
            )
            .child(
                resizable_panel()
                    .size_range(px(320.)..Pixels::MAX)
                    .child(center),
            )
            .child(
                resizable_panel()
                    .size(px(430.))
                    .size_range(px(280.)..px(780.))
                    .fixed()
                    .visible(show_agent_dock)
                    .child(self.agent_panel(cx)),
            );

        let body: AnyElement = if let Some(terminal) = terminal {
            v_resizable("workspace-v-split")
                .child(
                    resizable_panel()
                        .size_range(px(220.)..Pixels::MAX)
                        .child(main_row),
                )
                .child(
                    resizable_panel()
                        .size(px(280.))
                        .size_range(px(140.)..px(560.))
                        .fixed()
                        .child(terminal),
                )
                .into_any_element()
        } else {
            main_row.into_any_element()
        };

        v_flex()
            .relative()
            .size_full()
            .bg(c::bg())
            .text_color(c::text())
            .capture_key_down(cx.listener(Self::handle_modal_capture_key))
            .on_action(
                cx.listener(|this, _: &ToggleTerminal, window, cx| {
                    this.toggle_terminal(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &NewTerminalTab, window, cx| {
                this.new_terminal_tab(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
                this.sidebar_open = !this.sidebar_open;
                this.save_shell_preferences();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleAgentDock, _, cx| {
                this.toggle_agent_dock(cx);
            }))
            .on_action(cx.listener(|this, _: &QuickOpenFile, window, cx| {
                if this.quick_open_open {
                    this.close_quick_open(window, cx);
                } else {
                    this.open_quick_file(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &GoToLine, window, cx| {
                if this.goto_line_open {
                    this.close_goto_line(window, cx);
                } else {
                    this.open_goto_line(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &SwitchWorkspace, _, cx| {
                this.toggle_workspace_menu(cx);
            }))
            .on_action(cx.listener(|this, _: &GoToDocumentSymbol, window, cx| {
                if this.symbol_picker_open && this.symbol_picker_mode == SymbolMode::Document {
                    this.close_symbol_picker(window, cx);
                } else {
                    this.open_symbol_picker(SymbolMode::Document, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &GoToWorkspaceSymbol, window, cx| {
                if this.symbol_picker_open && this.symbol_picker_mode == SymbolMode::Workspace {
                    this.close_symbol_picker(window, cx);
                } else {
                    this.open_symbol_picker(SymbolMode::Workspace, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &WorkspaceSearch, window, cx| {
                this.open_workspace_search(window, cx);
            }))
            .on_action(cx.listener(|this, _: &WorkspaceReplace, window, cx| {
                this.open_workspace_replace(window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenDiffView, _, cx| {
                this.open_view(ViewKind::Diff, cx);
            }))
            .on_action(cx.listener(|this, _: &TogglePreview, window, cx| {
                this.toggle_preview(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleSplitEditor, window, cx| {
                this.toggle_split_editor(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleSoftWrap, window, cx| {
                this.toggle_soft_wrap(window, cx);
            }))
            .on_action(cx.listener(|this, _: &SendSelectionToAgent, window, cx| {
                this.send_selection_to_agent(window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenInlineEdit, window, cx| {
                if this.inline_edit_open {
                    this.close_inline_edit(window, cx);
                } else {
                    this.open_inline_edit(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| {
                this.adjust_editor_font(1., false, cx);
            }))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| {
                this.adjust_editor_font(-1., false, cx);
            }))
            .on_action(cx.listener(|this, _: &ZoomReset, _, cx| {
                this.adjust_editor_font(0., true, cx);
            }))
            .on_action(cx.listener(|this, _: &FormatDocument, window, cx| {
                this.format_active_file(window, cx);
            }))
            .on_action(cx.listener(|this, _: &RenameSymbol, window, cx| {
                this.rename_symbol(window, cx);
            }))
            .on_action(cx.listener(|this, _: &QuickFix, window, cx| {
                this.open_quick_fix(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleLineComment, window, cx| {
                this.active_editor()
                    .update(cx, |e, cx| e.toggle_line_comment(window, cx));
            }))
            .on_action(cx.listener(|this, _: &MoveLineUp, window, cx| {
                this.active_editor()
                    .update(cx, |e, cx| e.move_lines_active(true, window, cx));
            }))
            .on_action(cx.listener(|this, _: &MoveLineDown, window, cx| {
                this.active_editor()
                    .update(cx, |e, cx| e.move_lines_active(false, window, cx));
            }))
            .on_action(cx.listener(|this, _: &DeleteLine, window, cx| {
                this.active_editor()
                    .update(cx, |e, cx| e.delete_lines_active(window, cx));
            }))
            .on_action(cx.listener(|this, _: &DuplicateLine, window, cx| {
                this.active_editor()
                    .update(cx, |e, cx| e.duplicate_lines_active(window, cx));
            }))
            .on_action(cx.listener(|this, _: &SelectNextOccurrence, window, cx| {
                this.active_editor()
                    .update(cx, |e, cx| e.select_next_occurrence(window, cx));
            }))
            .on_action(cx.listener(|this, _: &NextHunk, window, cx| {
                this.active_editor()
                    .update(cx, |e, cx| e.jump_hunk(true, window, cx));
            }))
            .on_action(cx.listener(|this, _: &PrevHunk, window, cx| {
                this.active_editor()
                    .update(cx, |e, cx| e.jump_hunk(false, window, cx));
            }))
            .on_action(cx.listener(|this, _: &SaveFile, window, cx| {
                this.save_active_file(window, cx);
            }))
            .on_action(cx.listener(|this, _: &SaveAllFiles, _, cx| {
                this.save_all_files(cx);
            }))
            .on_action(cx.listener(|this, _: &CloseEditorTab, window, cx| {
                this.active_editor()
                    .update(cx, |e, cx| e.close_active(window, cx));
            }))
            .on_action(cx.listener(|this, _: &NextEditorTab, window, cx| {
                this.active_editor()
                    .update(cx, |e, cx| e.next_tab(window, cx));
            }))
            .on_action(cx.listener(|this, _: &PrevEditorTab, window, cx| {
                this.active_editor()
                    .update(cx, |e, cx| e.prev_tab(window, cx));
            }))
            .on_action(cx.listener(|this, _: &OpenCommandPalette, window, cx| {
                let opening = !this.palette_open;
                this.close_all_overlays(window, cx);
                this.palette_open = opening;
                this.modal_selected_index = 0;
                if this.palette_open {
                    this.palette_query.update(cx, |s, cx| s.focus(window, cx));
                }
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &OpenExtensions, _, cx| {
                this.open_view(ViewKind::Extensions, cx);
            }))
            .child(self.title_bar(cx))
            .child(div().flex_1().min_h_0().w_full().child(body))
            .child(self.status_bar(cx))
            .child(self.quick_open_panel(cx))
            .child(self.symbol_picker_panel(cx))
            .child(self.branch_menu_panel(cx))
            .child(self.gojo_menu_panel(cx))
            .child(self.inline_edit_panel(cx))
            .child(self.goto_line_panel(cx))
            .child(self.quick_fix_panel(cx))
            .child(self.workspace_menu_panel(cx))
            .when(self.palette_open, |d| {
                d.child(
                    div()
                        .absolute()
                        .top(px(46.))
                        .left_0()
                        .right_0()
                        .child(self.palette_panel(cx)),
                )
            })
            .when(self.notifications_open, |d| {
                d.child(
                    div()
                        .absolute()
                        .top(px(46.))
                        .left_0()
                        .right_0()
                        .child(self.notifications_panel(cx)),
                )
            })
    }
}

pub(crate) fn render_entry(
    ix: usize,
    entry: &Entry,
    md_style: &TextViewStyle,
    transcript: WeakEntity<Transcript>,
) -> AnyElement {
    match entry {
        Entry::User(text) => div()
            .pt_5()
            .child(
                div()
                    .px_3()
                    .py_2()
                    .rounded_lg()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::surface())
                    .text_sm()
                    .child(text.clone()),
            )
            .into_any_element(),
        Entry::Thinking(label) => h_flex()
            .pt_3()
            .gap_1p5()
            .text_xs()
            .text_color(c::text_placeholder())
            .child(Icon::new(IconName::ChevronRight).xsmall())
            .child(label.clone())
            .into_any_element(),
        Entry::Notice { text, error } => h_flex()
            .pt_3()
            .gap_1p5()
            .text_xs()
            .text_color(if *error {
                c::red()
            } else {
                c::text_placeholder()
            })
            .child(
                Icon::new(if *error {
                    IconName::CircleX
                } else {
                    IconName::Info
                })
                .xsmall(),
            )
            .child(text.clone())
            .into_any_element(),
        Entry::Tool {
            icon,
            title,
            detail,
            state,
        } => {
            let target = transcript::extract_tool_target(title);
            div()
                .pt_2()
                .child(
                    v_flex()
                        .rounded_md()
                        .border_1()
                        .border_color(c::border())
                        .overflow_hidden()
                        .child(
                            h_flex()
                                .px_2()
                                .h(px(28.))
                                .gap_1p5()
                                .bg(c::surface())
                                .text_xs()
                                .child(Icon::new(icon.clone()).xsmall().text_color(c::text_muted()))
                                .child(
                                    div()
                                        .flex_1()
                                        .truncate()
                                        .text_color(c::text_muted())
                                        .child(title.clone()),
                                )
                                .when_some(target, |row, (file_path, is_edit)| {
                                    let open_tx = transcript.clone();
                                    let diff_tx = transcript.clone();
                                    row.when(is_edit, |r| {
                                        r.child(
                                            div()
                                                .id(("tool-diff", ix))
                                                .px_1p5()
                                                .py_0p5()
                                                .rounded_sm()
                                                .bg(c::element())
                                                .text_color(c::accent())
                                                .cursor_pointer()
                                                .hover(|s| s.bg(c::element_selected()))
                                                .on_click(move |_, _, cx| {
                                                    if let Some(t) = diff_tx.upgrade() {
                                                        t.update(cx, |t, cx| t.emit_open_diff(cx));
                                                    }
                                                })
                                                .child("Diff"),
                                        )
                                    })
                                    .child(
                                        div()
                                            .id(("tool-open", ix))
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded_sm()
                                            .bg(c::element())
                                            .text_color(c::text_muted())
                                            .cursor_pointer()
                                            .hover(|s| {
                                                s.bg(c::element_selected()).text_color(c::text())
                                            })
                                            .on_click(move |_, _, cx| {
                                                if let Some(t) = open_tx.upgrade() {
                                                    t.update(cx, |t, cx| {
                                                        t.emit_open_file(file_path.clone(), cx);
                                                    });
                                                }
                                            })
                                            .child("Open"),
                                    )
                                })
                                .child(match state {
                                    ToolState::Done => Icon::new(IconName::Check)
                                        .xsmall()
                                        .text_color(c::green())
                                        .into_any_element(),
                                    ToolState::Failed => Icon::new(IconName::CircleX)
                                        .xsmall()
                                        .text_color(c::red())
                                        .into_any_element(),
                                    ToolState::Running => {
                                        spinner(("tool-spin", ix), c::accent()).into_any_element()
                                    }
                                }),
                        )
                        .when(!detail.is_empty(), |d| {
                            d.child(
                                div()
                                    .px_2()
                                    .py_1p5()
                                    .bg(c::editor_dark())
                                    .border_t_1()
                                    .border_color(c::border())
                                    .font_family(MONO)
                                    .text_xs()
                                    .text_color(c::text_muted())
                                    .child(detail.clone()),
                            )
                        }),
                )
                .into_any_element()
        }
        Entry::Assistant(md) => div()
            .pt_3()
            .text_sm()
            .child(
                TextView::markdown(("assistant", ix), md.clone())
                    .style(md_style.clone())
                    .selectable(true),
            )
            .into_any_element(),
    }
}

/// Markdown surfaces in One Dark: code blocks on the editor background,
/// tables on the raised surface, inline code as a subtle chip.
pub(crate) fn markdown_style(cx: &App) -> TextViewStyle {
    let code_block = StyleRefinement {
        background: Some(c::editor_dark().into()),
        ..Default::default()
    };
    let table = StyleRefinement {
        background: Some(c::bg().into()),
        ..Default::default()
    };
    let table_head = StyleRefinement {
        background: Some(c::surface().into()),
        ..Default::default()
    };
    TextViewStyle {
        highlight_theme: cx.theme().highlight_theme.clone(),
        is_dark: palette::active().mode() == ThemeMode::Dark,
        code_block,
        table,
        table_head,
        inline_code: HighlightStyle {
            background_color: Some(c::element()),
            ..Default::default()
        },
        ..TextViewStyle::default()
    }
}

fn icon_button(id: &'static str, icon: IconName, tip: &'static str) -> Button {
    Button::new(id).ghost().xsmall().icon(icon).tooltip(tip)
}

/// A button inside an approval or question card; the primary one is filled.
fn request_button(id: (&'static str, usize), label: String, primary: bool) -> Button {
    let button = Button::new(id).small().label(label);
    if primary {
        button.primary()
    } else {
        button
    }
}

/// A muted line inside the model menu.
fn menu_note(text: String) -> AnyElement {
    div()
        .px_2()
        .py_2()
        .text_xs()
        .text_color(c::text_muted())
        .child(text)
        .into_any_element()
}

/// "now", "5m", "3h", "2d" from a unix timestamp in seconds.
fn relative_time(modified: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(modified);
    age_label(now.saturating_sub(modified))
}

fn age_label(age: u64) -> String {
    match age {
        0..=59 => "now".into(),
        60..=3599 => format!("{}m", age / 60),
        3600..=86399 => format!("{}h", age / 3600),
        _ => format!("{}d", age / 86400),
    }
}

/// Folds a saved conversation's events into transcript rows.
fn restored_entries(events: &[AgentEvent]) -> Vec<Entry> {
    let mut entries = Vec::new();
    let mut tools: std::collections::HashMap<String, usize> = Default::default();
    for event in events {
        match event {
            AgentEvent::TurnStart { prompt, .. } => {
                entries.push(Entry::User(prompt.clone().into()))
            }
            AgentEvent::UserMessage { text } => entries.push(Entry::User(text.clone().into())),
            AgentEvent::AssistantDelta { text } => match entries.last_mut() {
                Some(Entry::Assistant(previous)) => {
                    *previous = format!("{previous}{text}").into();
                }
                _ => entries.push(Entry::Assistant(text.clone().into())),
            },
            AgentEvent::Reasoning { .. } => {
                if !matches!(entries.last(), Some(Entry::Thinking(_))) {
                    entries.push(Entry::Thinking("Thinking".into()));
                }
            }
            AgentEvent::ToolStart {
                task_id,
                name,
                detail,
            } => {
                let title = match detail {
                    Some(detail) if !detail.is_empty() => format!("{name}  {detail}"),
                    _ => name.clone(),
                };
                tools.insert(task_id.clone(), entries.len());
                entries.push(Entry::Tool {
                    icon: sample::tool_icon(name),
                    title: title.into(),
                    detail: SharedString::default(),
                    state: ToolState::Running,
                });
            }
            AgentEvent::ToolDelta { task_id, text }
            | AgentEvent::ToolResult {
                task_id: Some(task_id),
                text,
                ..
            } => {
                if let Some(&row) = tools.get(task_id) {
                    if let Some(Entry::Tool {
                        icon, title, state, ..
                    }) = entries.get(row).cloned()
                    {
                        entries[row] = Entry::Tool {
                            icon,
                            title,
                            detail: tail_lines(text, 6).into(),
                            state,
                        };
                    }
                }
            }
            AgentEvent::ToolEnd {
                task_id, status, ..
            } => {
                if let Some(row) = tools.remove(task_id) {
                    if let Some(Entry::Tool {
                        icon,
                        title,
                        detail,
                        ..
                    }) = entries.get(row).cloned()
                    {
                        let state = if matches!(status.as_str(), "failed" | "blocked" | "cancelled")
                        {
                            ToolState::Failed
                        } else {
                            ToolState::Done
                        };
                        entries[row] = Entry::Tool {
                            icon,
                            title,
                            detail,
                            state,
                        };
                    }
                }
            }
            AgentEvent::Notice { text } => entries.push(Entry::Notice {
                text: text.clone().into(),
                error: false,
            }),
            _ => {}
        }
    }
    entries
}

fn pill(id: &'static str, icon: IconName, label: &'static str) -> Stateful<Div> {
    h_flex()
        .id(id)
        .gap_1()
        .px_2()
        .h(px(24.))
        .rounded_md()
        .text_xs()
        .text_color(c::text_muted())
        .cursor_pointer()
        .hover(|s| s.bg(c::element_hover()))
        .child(Icon::new(icon).xsmall())
        .child(label)
}

fn chip(id: &'static str, icon: IconName, label: String, color: Hsla) -> Stateful<Div> {
    h_flex()
        .id(id)
        .gap_1()
        .px_1p5()
        .h(px(22.))
        .rounded_md()
        .hover(|s| s.bg(c::element_hover()))
        .on_mouse_down(MouseButton::Left, |_, window, _| {
            window.prevent_default();
        })
        .child(Icon::new(icon).xsmall().text_color(color))
        .child(label)
}

fn chip_button(id: &'static str, label: String) -> Stateful<Div> {
    h_flex()
        .id(id)
        .gap_0p5()
        .px_1p5()
        .h(px(22.))
        .rounded_md()
        .font_medium()
        .hover(|s| s.bg(c::element_hover()))
        .on_mouse_down(MouseButton::Left, |_, window, _| {
            window.prevent_default();
        })
        .child(label)
        .child(
            Icon::new(IconName::ChevronDown)
                .xsmall()
                .text_color(c::text_muted()),
        )
}

fn nav_row(
    id: &'static str,
    icon: IconName,
    label: &'static str,
    badge: Option<String>,
    active: bool,
) -> Stateful<Div> {
    h_flex()
        .id(id)
        .gap_2()
        .px_2()
        .h(px(28.))
        .rounded_md()
        .text_sm()
        .text_color(if active { c::text() } else { c::text_muted() })
        .cursor_pointer()
        .when(active, |d| d.bg(c::element_selected()))
        .when(!active, |d| {
            d.hover(|s| s.bg(c::element_hover()).text_color(c::text()))
        })
        .child(Icon::new(icon).small())
        .child(div().flex_1().child(label))
        .when_some(badge, |d, b| {
            d.child(
                div()
                    .px_1p5()
                    .rounded_full()
                    .bg(c::element())
                    .text_xs()
                    .child(b),
            )
        })
}

fn dot(color: Hsla) -> Div {
    div().size(px(7.)).rounded_full().bg(color).flex_none()
}

/// A status dot that breathes while its work is live. Synced so every live
/// dot pulses together, and capped at 30 fps: with demand-driven vsync this
/// is what keeps the window waking, so it shouldn't wake it more than needed.
fn pulse_dot(id: impl Into<ElementId>, color: Hsla) -> AnimationElement<Div> {
    dot(color).with_animation(
        id,
        Animation::new(std::time::Duration::from_millis(1400))
            .repeat_synced()
            .with_easing(pulsating_between(0.3, 1.))
            .with_max_fps(30.),
        |dot, opacity| dot.opacity(opacity),
    )
}

/// A spinning loader for in-flight work (gpui-component's `Spinner` can't
/// cap its frame rate).
fn spinner(id: impl Into<ElementId>, color: Hsla) -> AnimationElement<Icon> {
    Icon::new(IconName::LoaderCircle)
        .xsmall()
        .text_color(color)
        .with_animation(
            id,
            Animation::new(std::time::Duration::from_millis(900))
                .repeat_synced()
                .with_max_fps(60.),
            |icon, delta| icon.transform(Transformation::rotate(percentage(delta))),
        )
}

/// Side-by-side installs drop a `side-by-side.txt` next to the executable:
/// the shell then runs with its own identity and config directory (the
/// backend's `VELUM_ISOLATED_TEST` + `VELUM_CODE_CONFIG_DIR` contract), so it
/// never hands off to a running WebView app. The file's first non-comment
/// line may name the config directory; otherwise it defaults to
/// `%LOCALAPPDATA%\Velum Code GPUI\config`. Explicit environment wins.
fn apply_sidecar_env() {
    if std::env::var_os("VELUM_ISOLATED_TEST").is_some()
        || std::env::var_os("VELUM_CODE_CONFIG_DIR").is_some()
    {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Some(dir) = exe.parent() else {
        return;
    };
    let Ok(text) = std::fs::read_to_string(dir.join("side-by-side.txt")) else {
        return;
    };
    let named = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .map(std::path::PathBuf::from);
    let config = named.or_else(|| {
        std::env::var_os("LOCALAPPDATA").map(|base| {
            std::path::PathBuf::from(base)
                .join("Velum Code GPUI")
                .join("config")
        })
    });
    if let Some(config) = config {
        std::env::set_var("VELUM_ISOLATED_TEST", "1");
        std::env::set_var("VELUM_CODE_CONFIG_DIR", config);
    }
}

fn main() {
    apply_sidecar_env();
    // The backend relaunches this executable as its per-turn MCP tool adapter.
    if velum_code_lib::headless::tool_adapter_main() {
        return;
    }
    // Teach the highlight registry the spellings files and fences use
    // (jsx, pyi, htm, kts, ...) before the first frame renders.
    languages::register_aliases();
    let app = gpui_platform::application().with_assets(gpui_kit_assets::Assets);
    app.run(|cx: &mut App| {
        gpui_component::init(cx);
        cx.bind_keys([
            KeyBinding::new("ctrl-`", ToggleTerminal, None),
            KeyBinding::new("ctrl-shift-`", NewTerminalTab, None),
            KeyBinding::new("ctrl-b", ToggleSidebar, None),
            KeyBinding::new("ctrl-shift-a", ToggleAgentDock, None),
            KeyBinding::new("ctrl-p", QuickOpenFile, None),
            KeyBinding::new("ctrl-g", GoToLine, None),
            KeyBinding::new("ctrl-alt-o", SwitchWorkspace, None),
            KeyBinding::new("ctrl-shift-o", GoToDocumentSymbol, None),
            KeyBinding::new("ctrl-t", GoToWorkspaceSymbol, None),
            KeyBinding::new("ctrl-shift-f", WorkspaceSearch, None),
            KeyBinding::new("ctrl-shift-h", WorkspaceReplace, None),
            KeyBinding::new("ctrl-shift-g", OpenDiffView, None),
            KeyBinding::new("ctrl-shift-v", TogglePreview, None),
            KeyBinding::new("ctrl-\\", ToggleSplitEditor, None),
            KeyBinding::new("alt-z", ToggleSoftWrap, None),
            KeyBinding::new("ctrl-l", SendSelectionToAgent, None),
            KeyBinding::new("ctrl-k", OpenInlineEdit, None),
            KeyBinding::new("ctrl-=", ZoomIn, None),
            KeyBinding::new("ctrl--", ZoomOut, None),
            KeyBinding::new("ctrl-0", ZoomReset, None),
            KeyBinding::new("shift-alt-f", FormatDocument, None),
            KeyBinding::new("f2", RenameSymbol, None),
            KeyBinding::new("ctrl-.", QuickFix, None),
            KeyBinding::new("ctrl-/", ToggleLineComment, None),
            KeyBinding::new("alt-up", MoveLineUp, None),
            KeyBinding::new("alt-down", MoveLineDown, None),
            KeyBinding::new("ctrl-shift-k", DeleteLine, None),
            KeyBinding::new("shift-alt-down", DuplicateLine, None),
            KeyBinding::new("ctrl-d", SelectNextOccurrence, None),
            KeyBinding::new("alt-f5", NextHunk, None),
            KeyBinding::new("shift-alt-f5", PrevHunk, None),
            KeyBinding::new("ctrl-s", SaveFile, None),
            KeyBinding::new("ctrl-shift-s", SaveAllFiles, None),
            KeyBinding::new("ctrl-w", CloseEditorTab, None),
            KeyBinding::new("ctrl-tab", NextEditorTab, None),
            KeyBinding::new("ctrl-shift-tab", PrevEditorTab, None),
            KeyBinding::new("ctrl-shift-p", OpenCommandPalette, None),
            KeyBinding::new("ctrl-shift-x", OpenExtensions, None),
        ]);
        let initial_theme = palette::AppTheme::OneDark;
        palette::set_active(initial_theme);
        let config: ThemeConfig = serde_json::from_str(initial_theme.json()).expect("theme json");
        Theme::change(initial_theme.mode(), None, cx);
        Theme::global_mut(cx).apply_config(&Rc::new(config));

        let bounds = Bounds::centered(None, size(px(1280.), px(820.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(760.), px(480.))),
            ..TitleBar::window_options()
        };
        cx.open_window(options, |window, cx| {
            let view = cx.new(|cx| Workspace::new(window, cx));
            cx.new(|cx| Root::new(view, window, cx))
        })
        .expect("open window");
        cx.activate(true);
    });
}

enum CoalescedEvent {
    Agent(String, Update),
    Interactions(String),
}

fn catalog_cache_path() -> PathBuf {
    #[cfg(windows)]
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        return PathBuf::from(local)
            .join("Velum Code GPUI")
            .join("catalog-cache.json");
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("velum-code-gpui")
            .join("catalog-cache.json");
    }
    std::env::temp_dir().join("velum-code-gpui-catalog-cache.json")
}

fn load_catalog_cache() -> HashMap<Provider, Catalog> {
    let Ok(raw) = std::fs::read_to_string(catalog_cache_path()) else {
        return HashMap::new();
    };
    serde_json::from_str::<HashMap<Provider, Catalog>>(&raw).unwrap_or_default()
}

fn save_catalog_cache(catalogs: &HashMap<Provider, Catalog>) {
    let path = catalog_cache_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(payload) = serde_json::to_string(catalogs) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, payload).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

fn reasoning_label(effort: &str) -> SharedString {
    match effort {
        "none" => "Off".into(),
        "minimal" => "Minimal".into(),
        "low" => "Low".into(),
        "medium" => "Medium".into(),
        "high" => "High".into(),
        "xhigh" => "Extra High".into(),
        "max" => "Max".into(),
        "ultra" => "Ultra".into(),
        "" => "Default".into(),
        other => other.to_owned().into(),
    }
}

fn reasoning_description(effort: &str) -> &'static str {
    match effort {
        "none" => "Direct responses with extended thinking disabled.",
        "minimal" => "Very light reasoning for quick lookups.",
        "low" => "Fast responses with light step-by-step thinking.",
        "medium" => "Balanced speed and reasoning depth for everyday coding.",
        "high" => "Deep multi-step reasoning for complex refactors and debugging.",
        "xhigh" => "Extended reasoning budget for tough architecture & edge cases.",
        "max" | "ultra" => "Maximum reasoning depth before answering.",
        _ => "Provider-defined reasoning effort level.",
    }
}

fn record_recent_workspace(list: &mut Vec<String>, path: &str) {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return;
    }
    list.retain(|existing| !existing.eq_ignore_ascii_case(trimmed));
    list.insert(0, trimmed.to_owned());
    if list.len() > 12 {
        list.truncate(12);
    }
}

#[cfg(test)]
mod tests {
    use super::{reasoning_description, reasoning_label, record_recent_workspace};

    #[test]
    fn records_mru_workspaces_deduplicated_and_capped() {
        let mut recent = Vec::new();
        for i in 0..15 {
            record_recent_workspace(&mut recent, &format!(r"C:\work\proj-{i}"));
        }
        assert_eq!(recent.len(), 12);
        assert_eq!(recent[0], r"C:\work\proj-14");
        record_recent_workspace(&mut recent, r"c:\work\proj-10");
        assert_eq!(recent.len(), 12);
        assert_eq!(recent[0], r"c:\work\proj-10");
    }

    #[test]
    fn formats_reasoning_labels_and_descriptions() {
        assert_eq!(reasoning_label("none").as_ref(), "Off");
        assert_eq!(reasoning_label("low").as_ref(), "Low");
        assert_eq!(reasoning_label("medium").as_ref(), "Medium");
        assert_eq!(reasoning_label("high").as_ref(), "High");
        assert_eq!(reasoning_label("xhigh").as_ref(), "Extra High");
        assert_eq!(reasoning_label("max").as_ref(), "Max");
        assert!(!reasoning_description("high").is_empty());
    }
}
