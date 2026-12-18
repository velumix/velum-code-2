#![windows_subsystem = "windows"]
//! Velum desktop shell prototype on GPUI, styled after Zed's One Dark.
mod backend;
mod bootstrap;
mod checkpoints;
mod colab_mcp;
mod diff_view;
mod editor;
mod explorer;
mod ext_host;
mod extensions;
mod gpu_viewport;
mod hud;
mod jupyter;
mod languages;
mod lsp;
mod motion;
mod notebook;
mod palette;
mod panels;
mod preview;
mod sample;
mod search;
mod status_monitor;
mod terminal;
mod themes;
mod toolchains;
mod transcript;
mod tray;
mod ui;
#[cfg(feature = "unified-agent-runtime")]
mod unified_runtime;
mod updater;
mod watcher;
mod workspace;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use crate::ui::UiStyled as _;
use backend::{
    BotProfile, BotsView, Catalog, Event as BackendEvent, KanbanBoard, MemoryView, PluginInstalled,
    PluginPreview, Provider, ProviderInfo, RunOptions, Summary, Update,
};
use diff_view::{DiffPanel, DiffPanelEvent};
use editor::{EditorEvent, EditorPane};
use explorer::{ExplorerEvent, FileExplorer, IndexedFile};
use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    h_flex,
    input::{InputEvent, TextareaState},
    resizable::{h_resizable, resizable_panel, v_resizable},
    text::{TextView, TextViewStyle},
    v_flex, ActiveTheme as _, Icon, IconName, Root, Sizable as _, Theme, ThemeConfig, TitleBar,
};
use palette as c;
use preview::{PreviewEvent, PreviewPane};
use sample::{Entry, Thread, ToolState};
use search::{SearchEvent, SearchPanel};
use terminal::TerminalDock;
use transcript::{Transcript, TranscriptEvent};
use workspace::{load_catalog_cache, spinner};

actions!(
    velum,
    [
        NewChat,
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
        GoToDefinitionKey,
        FindReferences,
        NextProblem,
        PrevProblem,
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
        SaveFile,
        SaveAllFiles,
        CloseEditorTab,
        ReopenClosedTab,
        NextEditorTab,
        PrevEditorTab,
        OpenCommandPalette,
        OpenExtensions,
        OpenSettings,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BottomDrawerTab {
    Terminal,
    Problems,
}

#[derive(Clone, Debug)]
pub(crate) struct InlineEditReview {
    pub(crate) path: PathBuf,
    pub(crate) display_ref: String,
    pub(crate) before_text: String,
    pub(crate) hunks: Vec<diff_view::GitHunk>,
    pub(crate) selected_hunk: usize,
}

/// What the center column shows: the code editor, full-width agent chat, or
/// one of the panels reachable from the sidebar footer.
#[derive(Clone, Copy, PartialEq)]
enum ViewKind {
    Dashboard,
    Editor,
    Notebook,
    Colab,
    Gojo,
    Beads,
    Email,
    GitHub,
    Diff,
    Chat,
    Kanban,
    Automations,
    Bots,
    Team,
    Memory,
    Extensions,
    Settings,
}

impl ViewKind {
    /// Full-area studio/tool views shown in the center column. When one is
    /// active, the left sidebar automatically steps aside so the opened view
    /// gets clean space instead of leaving Explorer/Search/Threads dangling.
    pub(crate) fn is_studio_panel(self) -> bool {
        !matches!(self, Self::Editor | Self::Notebook | Self::Chat)
    }

    /// Wide multi-column studio panels that need full horizontal breathing room
    /// by default, so the right Agent Dock auto-tucks until explicitly toggled
    /// open while viewing that studio.
    pub(crate) fn auto_tucks_agent_dock(self) -> bool {
        matches!(
            self,
            Self::Settings
                | Self::Extensions
                | Self::Email
                | Self::Beads
                | Self::GitHub
                | Self::Dashboard
                | Self::Team
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingsCategory {
    Appearance,
    EditorLsp,
    Shortcuts,
    ProvidersAuth,
    ToolsMcp,
    Gateways,
    RemoteAccess,
    Toolchains,
    WorkspaceUpdates,
}

impl SettingsCategory {
    pub(crate) const GROUPS: [(&'static str, &'static [Self]); 3] = [
        (
            "GENERAL",
            &[Self::Appearance, Self::EditorLsp, Self::Shortcuts],
        ),
        (
            "AI & CLOUD",
            &[
                Self::ProvidersAuth,
                Self::ToolsMcp,
                Self::Gateways,
                Self::RemoteAccess,
            ],
        ),
        ("DEVELOPMENT", &[Self::Toolchains, Self::WorkspaceUpdates]),
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::EditorLsp => "Editor & Layout",
            Self::Shortcuts => "Shortcuts",
            Self::ProvidersAuth => "Providers & Auth",
            Self::ToolsMcp => "Tools & MCP",
            Self::Gateways => "Gateways & Webhooks",
            Self::RemoteAccess => "Remote Access",
            Self::Toolchains => "Languages & LSP",
            Self::WorkspaceUpdates => "Workspace & Updates",
        }
    }

    pub(crate) fn subtitle(self) -> &'static str {
        match self {
            Self::Appearance => "Customize color themes, extension palettes, and file icon packs.",
            Self::EditorLsp => "Configure editor formatting, typography, indentation, and panel dimensions.",
            Self::Shortcuts => "Quick reference for navigation, editing, terminal, and AI agent keybindings.",
            Self::ProvidersAuth => "Manage AI provider CLIs, OAuth sessions, API keys, and cloud integrations.",
            Self::ToolsMcp => "Control agent tool approval policy, MCP bridge capabilities, and diagnostics.",
            Self::Gateways => "Connect Gmail, Outlook, Discord, Slack, Telegram, and inbound webhooks.",
            Self::RemoteAccess => "Monitor and steer VelumCode from a phone or tablet over LAN, Tailscale, Tunnel, or USB.",
            Self::Toolchains => "Auto-detect workspace languages and manage local LSP servers (including WebGPU WGSL & Roblox Luau).",
            Self::WorkspaceUpdates => "Inspect active workspace details, Ed25519-signed updates, and runtime status.",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExtensionsTab {
    VelumMarket,
    BrowseZed,
    BrowseOpenVsx,
    Installed,
    VelumPlugins,
    Skills,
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProblemsFilter {
    All,
    Errors,
    Warnings,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChatsFilter {
    All,
    Working,
    Workspace,
}

impl ChatsFilter {
    pub(crate) fn next(self) -> Self {
        match self {
            Self::All => Self::Working,
            Self::Working => Self::Workspace,
            Self::Workspace => Self::All,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::All => "All chats",
            Self::Working => "Working",
            Self::Workspace => "This workspace",
        }
    }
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
    /// Tracks whether the user explicitly toggled the Agent Dock open while on
    /// a wide multi-column studio panel (`auto_tucks_agent_dock()`).
    studio_agent_dock_override: Option<ViewKind>,
    view: ViewKind,
    /// Monotonic generation bumped on every view transition so entrance tweens replay cleanly.
    view_gen: u64,
    /// Multi-stage startup bootstrap state machine & opening animation overlay.
    bootstrap: bootstrap::BootstrapState,
    /// Active ~60fps tick pump while the opening animation is visible (dropped on `Done`).
    _bootstrap_tick: Option<Task<()>>,
    /// User-chosen workspace folder override (persisted in `settings.gpui`).
    workspace_override: Option<String>,
    /// Shared workspace LSP manager feeding both editor panes.
    lsp: Arc<lsp::LspManager>,
    /// Primary multi-tab syntax-highlighted code editor.
    editor: Entity<EditorPane>,
    /// Native GPUI `.ipynb` Jupyter / Google Colab notebook editor.
    notebook: Entity<notebook::NotebookPanel>,
    /// Scoped Node.js VS Code Extension Host sidecar (runs `Google.colab` & `.vsix` plugins).
    ext_host: Arc<ext_host::ExtHostManager>,
    /// In-process Google Colab MCP controller exposed to all harness models via `velum_code`.
    colab_mcp: Arc<colab_mcp::ColabMcpBridge>,
    _ext_host_pump: Task<()>,
    _colab_ui_pump: Task<()>,
    colab_stopping: bool,
    ext_status_items: Vec<ext_host::ExtStatusBarItem>,
    ext_progress: Option<String>,
    ext_commands: Vec<String>,
    kernel_picker_open: bool,
    kernel_picker_loading: bool,
    kernel_listing: ext_host::JupyterListing,
    kernel_picker_error: Option<String>,
    ext_quick_pick: Option<workspace::ExtQuickPickState>,
    ext_input_box: Option<workspace::ExtInputBoxState>,
    ext_input_field: Entity<TextareaState>,
    ext_message: Option<workspace::ExtMessageState>,
    /// Direct Jupyter/Colab URL input inside the built-in Google Colab Hub.
    colab_url_input: Entity<TextareaState>,
    /// Cached Node.js availability for the built-in Google Colab runtime engine.
    colab_node_available: bool,
    /// Secondary side-by-side split code editor (`Ctrl+\`).
    editor_split: Entity<EditorPane>,
    editor_split_open: bool,
    focused_editor: EditorGroup,
    format_on_save: bool,
    soft_wrap: bool,
    tab_size: u32,
    auto_save: bool,
    editor_font_size: f32,
    /// Antigravity-style split preview pane (images, SVG, live Markdown, WebView2).
    preview: Entity<PreviewPane>,
    preview_open: bool,
    /// Active extension webview panel hosted in the preview pane, if any.
    ext_webview_panel: Option<String>,
    /// Built-in Live Gojo Roblox Studio Mission Control dashboard state.
    gojo_hub: workspace::GojoHubState,
    _gojo_poll_pump: Task<()>,
    /// Native pure-Rust Velum Beads & Gas Town Mission Control state.
    beads_hub: workspace::BeadsHubState,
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
    file_index_in_flight: bool,
    file_index_dirty: bool,
    branch_load_in_flight: bool,
    branch_load_dirty: bool,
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
    installed_ext_query: Entity<TextareaState>,
    expanded_extension_id: Option<String>,
    /// Runtime extension awaiting explicit user confirmation before enabling
    /// unsandboxed Node.js execution in the Extension Host.
    pending_runtime_ext_enable: Option<String>,
    /// Cached README.md excerpts keyed by extension ID (loaded off the UI thread).
    ext_readme_cache: HashMap<String, Option<String>>,
    extensions_results: Vec<extensions::MarketplaceItem>,
    extensions_loading: bool,
    extensions_loaded_once: bool,
    extensions_installing: HashSet<String>,
    extensions_notice: Option<(String, bool)>,
    /// Velum command plugins (`velum-plugin.json`) & skills managed by the backend.
    velum_plugins: Vec<PluginInstalled>,
    plugin_catalog: Option<backend::PluginCatalogView>,
    plugin_repo_input: Entity<TextareaState>,
    plugin_preview: Option<PluginPreview>,
    plugin_busy: bool,
    velum_skills: Vec<backend::SkillInstalled>,
    skill_catalog: Option<backend::SkillCatalogView>,
    skill_github_results: Vec<backend::SkillGitHubRepo>,
    skill_preview: Option<backend::SkillPreview>,
    skill_busy: bool,
    skill_repo_input: Entity<TextareaState>,
    skill_search_input: Entity<TextareaState>,
    skill_local_name: Entity<TextareaState>,
    skill_local_desc: Entity<TextareaState>,
    skill_local_body: Entity<TextareaState>,
    skill_local_open: bool,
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
    /// Built-in standalone Gojo Roblox Studio sync state.
    gojo_installed: bool,
    has_gojo_place_file: bool,
    gojo_busy: bool,
    gojo_notice: Option<(String, bool)>,
    /// Lightweight Velum Forge doctor telemetry for Dashboard (UI lives in the `velumix.velum-forge` extension).
    forge_report: Option<backend::ForgeDoctorReport>,
    /// Grouped top-bar Workspace & Layout menu popover.
    title_tools_menu_open: bool,
    /// Grouped Activity Bar "More Tools" studio popover.
    activity_more_menu_open: bool,
    /// Cached open tab paths persisted per workspace in `settings.gpui`.
    saved_primary_tabs: Vec<String>,
    saved_split_tabs: Vec<String>,
    /// Unsent composer drafts persisted by conversation tab ID in `settings.gpui`.
    saved_drafts: HashMap<String, String>,
    /// Whether the active thread's agent todo/plan checklist shows all items.
    todos_expanded: bool,
    /// Floating `Ctrl+K` Inline AI Edit prompt & quick-diff banner state.
    inline_edit_open: bool,
    inline_edit_input: Entity<TextareaState>,
    inline_edit_target: Option<editor::InlineEditTarget>,
    inline_edit_pending_ref: Option<String>,
    inline_edit_pending_before: Option<(PathBuf, String)>,
    inline_edit_diff_ready: Option<String>,
    inline_edit_review: Option<InlineEditReview>,
    bottom_drawer_tab: BottomDrawerTab,
    problem_jump_index: usize,
    /// Floating `Ctrl+G` Go-to-Line modal state.
    goto_line_open: bool,
    goto_line_query: Entity<TextareaState>,
    /// Keyboard selection cursor shared across Quick Open, Symbol Picker, and Command Palette.
    modal_selected_index: usize,
    /// Shared scroll handle so Up/Down arrow navigation scrolls active picker rows into view.
    modal_scroll: ScrollHandle,
    /// Live search query input & active category tab for the Settings panel.
    settings_query: Entity<TextareaState>,
    settings_category: SettingsCategory,
    /// Currently expanded AI provider row in Settings -> Providers & Auth.
    settings_expanded_provider: Option<backend::Provider>,
    /// Whether the GitHub account auth drawer is expanded in Settings -> Providers & Auth.
    settings_github_expanded: bool,
    /// Live provider & GitHub authentication status and interactive sign-in state.
    auth_overview: backend::ProviderAuthOverview,
    auth_loading: bool,
    auth_busy: bool,
    auth_notice: Option<(String, bool)>,
    active_oauth: Option<workspace::ActiveOAuthFlow>,
    auth_code_input: Entity<TextareaState>,
    subq_key_input: Entity<TextareaState>,
    github_pat_input: Entity<TextareaState>,
    /// Built-in GitHub Hub state (profile, repo metadata, PRs, Issues, inline creation).
    github_tab: workspace::GitHubHubTab,
    github_filter: workspace::GitHubStateFilter,
    github_loading: bool,
    github_creating: bool,
    github_profile: Option<backend::GitHubUserProfile>,
    github_repo: Option<backend::GitHubRepoDetails>,
    github_pulls: Vec<backend::GitHubPullRequest>,
    github_issues: Vec<backend::GitHubIssue>,
    github_error: Option<String>,
    github_notice: Option<(String, bool)>,
    github_repo_input: Entity<TextareaState>,
    github_issue_title: Entity<TextareaState>,
    github_issue_body: Entity<TextareaState>,
    github_pr_diff_open: Option<u64>,
    github_pr_diff_text: Option<String>,
    github_pr_diff_loading: bool,
    github_pr_review_input: Entity<TextareaState>,
    github_pr_review_busy: bool,
    /// Remote & Mobile Companion Access state (LAN, Tailscale, Tunnel, USB).
    remote_status: Option<backend::RemoteStatus>,
    remote_usb_devices: Vec<backend::UsbDevice>,
    remote_invite: Option<backend::RemoteInvitation>,
    remote_busy: bool,
    remote_notice: Option<(String, bool)>,
    remote_ui: workspace::RemoteUiState,
    /// Automations & Scheduled Agent Jobs state.
    automation_view: Option<backend::AutomationView>,
    auto_loading: bool,
    auto_busy: bool,
    auto_notice: Option<(String, bool)>,
    auto_create_open: bool,
    auto_selected_bot: Option<String>,
    auto_cron_preview: Vec<u64>,
    auto_title_input: Entity<TextareaState>,
    auto_desc_input: Entity<TextareaState>,
    auto_cron_input: Entity<TextareaState>,
    auto_tz_input: Entity<TextareaState>,
    /// Team Room (Mission Control + bot group chat) state.
    team_view_data: Option<backend::TeamView>,
    team_loading: bool,
    team_notice: Option<(String, bool)>,
    team_filter: workspace::TeamFilter,
    team_input: Entity<TextareaState>,
    /// Newest room message ID the user has seen; drives the unread badge.
    team_seen_id: Option<String>,
    /// True once the initial Team Room snapshot for the active workspace has been seen.
    team_seen_initialized: bool,
    /// Team Room feed scroll; pinned to the newest message on arrival.
    team_scroll: ScrollHandle,
    /// Newest message id rendered so far; a change scrolls the feed down.
    team_last_id: Option<String>,
    team_confirm_clear: bool,
    /// Whether the right-hand Team Overview inspector panel is open.
    team_overview_open: bool,
    /// Optional bot ID filter to focus the Team Room stream on one bot.
    team_bot_filter: Option<String>,
    /// Monotonic generation counter to discard stale async Team Room snapshots.
    team_req_gen: u64,
    /// Agent Tools / MCP Bridge permissions, workspace access probe, and diagnostics.
    tools_permissions: backend::ToolBridgePermissions,
    tools_status: Option<serde_json::Value>,
    workspace_access: Option<backend::WorkspaceAccess>,
    diagnostics_json: Option<String>,
    tools_loading: bool,
    tools_notice: Option<(String, bool)>,
    /// Live filter input for the Threads & History sidebar.
    thread_search: Entity<TextareaState>,
    /// Hermes-inspired Chats sidebar state (search visibility, filter mode, collapsibles).
    chats_search_open: bool,
    chats_filter: ChatsFilter,
    chats_device_collapsed: bool,
    chats_agent_collapsed: bool,
    /// Inline chat title editor in the Chat top bar.
    chat_title_editing: bool,
    chat_title_input: Entity<TextareaState>,
    /// Persisted layout sizes for Sidebar, Agent dock, and Terminal dock.
    sidebar_width: f32,
    agent_width: f32,
    terminal_height: f32,
    terminal_maximized: bool,
    /// MRU recent workspace folders persisted under `settings.gpui.recent_workspaces`.
    recent_workspaces: Vec<String>,
    synced_workspace: String,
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
    checkpoint_review_expanded: bool,
    /// Floating `Ctrl+.` LSP Quick Fix / Code Actions modal state.
    quick_fix_open: bool,
    quick_fix_loading: bool,
    quick_fix_items: Vec<lsp::QuickFixItem>,
    /// Floating `Shift+F12` LSP Find All References modal state.
    references_open: bool,
    references_loading: bool,
    references_items: Vec<lsp::ReferenceItem>,
    /// Docked bottom Problems Drawer severity filter.
    problems_filter: ProblemsFilter,
    transcript: Entity<Transcript>,
    composer: Entity<TextareaState>,
    backend: Backend,
    /// Pending tool approvals for background automation runs (`bot-run-*`), keyed by session id.
    automation_approvals: HashMap<String, backend::Snapshot>,
    /// Auto-approve tool calls instead of asking.
    yolo: bool,
    /// Provider and model choices for new conversations in this shell.
    provider: Provider,
    options: RunOptions,
    /// Model catalogs by provider, loaded on demand; discovery is slow.
    catalogs: HashMap<Provider, Catalog>,
    catalog_stale: HashSet<Provider>,
    catalog_loading: HashSet<Provider>,
    /// Account-level remaining quota & rate-limit windows per provider.
    provider_quotas: HashMap<Provider, backend::ProviderQuota>,
    provider_quota_loading: HashSet<Provider>,
    /// Every provider with its CLI presence, once the scan lands.
    provider_list: Option<Vec<ProviderInfo>>,
    model_menu: bool,
    model_preview: Option<Provider>,
    usage_menu: bool,
    skills_menu: bool,
    thread_picker_open: bool,
    /// Keyboard selection inside the `/command` and `@file` composer popups.
    suggestion_ix: usize,
    /// Esc hides the composer popups until the text changes again.
    suggestion_dismissed: bool,
    /// Queued message id being edited in the composer, if any.
    queue_edit: Option<String>,
    /// Saved conversations from earlier sessions.
    history: Vec<Summary>,
    /// Kanban board for the active workspace, once loaded.
    board: Option<KanbanBoard>,
    /// Bot profiles, once loaded.
    bots_view: Option<BotsView>,
    /// Native Bots Studio & Bot Creation Workbench state.
    bot_studio: workspace::BotStudioState,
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
    question_input: Entity<TextareaState>,
    selected_note: Option<String>,
    notifications: Vec<Notification>,
    /// Short-lived messages in the bottom-right corner; see `workspace::toast`.
    toasts: Vec<workspace::Toast>,
    next_toast_id: u64,
    /// Holds keyboard focus when nothing inside the window does. GPUI sends
    /// keystrokes along the focused element's path; with no focus, or focus on
    /// an element no longer drawn, that path is only the window root, which
    /// never reaches the `on_action` handlers on this view: every global
    /// shortcut would be dead.
    focus_handle: FocusHandle,
    palette_open: bool,
    notifications_open: bool,
    more_menu: bool,
    /// Current git branch of the active workspace, if it is a repository.
    branch: String,
    /// Multi-tab docked terminal, kept running while hidden (as in Zed).
    terminal: Option<Entity<TerminalDock>>,
    terminal_open: bool,
    _terminal_events: Option<Subscription>,
    /// Lightweight 250ms tick loop active only while at least one thread is running.
    _status_timer: Option<Task<()>>,
    /// Lightweight 1s elapsed-time ticker active strictly while a Beads convoy is running.
    beads_elapsed_tick: Option<Task<()>>,
    /// Serialized background writer for `settings.gpui` so rapid changes never race.
    prefs_tx: std::sync::mpsc::Sender<(backend::AppHandle, serde_json::Value)>,
    /// The shell window, for restoring it from the tray.
    window_handle: AnyWindowHandle,
    /// Kept alive so the tray icon lives as long as the app.
    _tray: Option<tray::Tray>,
    _ui_bridge_pump: Task<()>,
    market_filter: Option<backend::MarketKind>,
    profile_mem_input: Entity<TextareaState>,
    gw_name_input: Entity<TextareaState>,
    gw_secret_input: Entity<TextareaState>,
    gw_kind: backend::GatewayKind,
    gw_email_provider: backend::EmailProvider,
    gw_email_client_id_input: Entity<TextareaState>,
    gw_email_client_secret_input: Entity<TextareaState>,
    gw_email_sign_in: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    gw_notice: Option<(String, bool)>,
    email_hub: workspace::EmailHubState,
    wh_name_input: Entity<TextareaState>,
    routine_name_input: Entity<TextareaState>,
    routine_cron_input: Entity<TextareaState>,
    routine_tz_input: Entity<TextareaState>,
    routine_prompt_input: Entity<TextareaState>,
    routine_auto_approve: bool,
    routine_expanded_notepad: Option<String>,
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
                    } else {
                        this.toast(
                            format!("Couldn't open {}: file not found.", path.display()),
                            workspace::ToastKind::Error,
                            cx,
                        );
                    }
                }
                TranscriptEvent::OpenFileAt(raw, line) => {
                    let candidate = PathBuf::from(raw);
                    let path = if candidate.is_absolute() {
                        candidate
                    } else {
                        PathBuf::from(this.workspace_path()).join(candidate)
                    };
                    if path.exists() {
                        this.open_in_editor(
                            path,
                            Some((*line).min(u32::MAX as usize) as u32),
                            Some(1),
                            window,
                            cx,
                        );
                    } else {
                        this.toast(
                            format!("Couldn't open {}: file not found.", path.display()),
                            workspace::ToastKind::Error,
                            cx,
                        );
                    }
                }
                TranscriptEvent::OpenPreview(target) => {
                    this.open_preview_target(target, window, cx);
                }
                TranscriptEvent::SendPrompt(prompt) => {
                    this.send_direct_prompt(prompt.clone(), window, cx);
                }
                TranscriptEvent::OpenDiff => {
                    this.show_view(ViewKind::Diff, cx);
                }
                TranscriptEvent::EditMessage(text) => {
                    this.composer.update(cx, |s, cx| {
                        s.set_value(text.clone(), window, cx);
                        s.focus(window, cx);
                    });
                    this.suggestion_ix = 0;
                    this.suggestion_dismissed = false;
                    cx.notify();
                }
                TranscriptEvent::Notice(text) => {
                    // "Copied … to clipboard": confirm it briefly, don't file it.
                    this.toast(text.clone(), workspace::ToastKind::Success, cx);
                }
            },
        );
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 10)
                .placeholder("Ask Velum anything — @ files, / commands")
        });
        // Enter sends, Shift+Enter keeps the newline; Change refreshes @// popups & draft.
        let send_on_enter = cx.subscribe_in(
            &composer,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { shift: false, .. } => this.send(window, cx),
                InputEvent::Change => {
                    // Typing re-opens a dismissed popup and re-anchors the selection.
                    this.suggestion_ix = 0;
                    this.suggestion_dismissed = false;
                    this.persist_active_draft(cx);
                    cx.notify();
                }
                _ => {}
            },
        );
        let question_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 4)
                .placeholder("Type your answer…")
        });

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
            1,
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
            "Quick open file…  (> commands · @ symbols · :line)",
            1,
            window,
            cx,
        );
        let quick_open_events = cx.subscribe_in(
            &quick_open_query,
            window,
            |this, state, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    let val = state.read(cx).value().to_string();
                    if let Some(rest) = val.strip_prefix('>') {
                        let initial = rest.to_owned();
                        this.open_palette_with_query(initial, window, cx);
                        return;
                    }
                    if let Some(rest) = val.strip_prefix('@') {
                        let initial = rest.to_owned();
                        this.open_symbol_picker_with_query(
                            SymbolMode::Document,
                            initial,
                            window,
                            cx,
                        );
                        return;
                    }
                    this.modal_selected_index = 0;
                    this.modal_scroll.scroll_to_item(0);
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
                    this.modal_scroll.scroll_to_item(0);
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
        let branch_input = input(
            "Filter branches or type new name — Up/Down selects, Enter runs",
            1,
            window,
            cx,
        );
        let branch_input_events = cx.subscribe_in(
            &branch_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.modal_selected_index = 0;
                    this.modal_scroll.scroll_to_item(0);
                    this.branch_error = None;
                    cx.notify();
                }
                InputEvent::PressEnter { shift: false, .. } => {
                    this.branch_menu_run_selected(window, cx);
                }
                _ => {}
            },
        );
        let settings_query = input(
            "Filter settings, providers, auth & shortcuts…",
            1,
            window,
            cx,
        );
        let settings_query_events = cx.subscribe_in(
            &settings_query,
            window,
            |_this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            },
        );
        let auth_code_input = input(
            "Paste Google authorization code — Enter to verify",
            1,
            window,
            cx,
        );
        let auth_code_events = cx.subscribe_in(
            &auth_code_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    this.submit_antigravity_code(window, cx);
                }
            },
        );
        let subq_key_input = input(
            "Paste SubQ API key (from console.subq.ai/api-keys) — Enter",
            1,
            window,
            cx,
        );
        let subq_key_events = cx.subscribe_in(
            &subq_key_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    this.save_subq_api_key(window, cx);
                }
            },
        );
        let github_pat_input = input(
            "Paste GitHub Personal Access Token (ghp_…) — Enter",
            1,
            window,
            cx,
        );
        let github_pat_events = cx.subscribe_in(
            &github_pat_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    this.save_github_pat(window, cx);
                }
            },
        );
        let github_repo_input = input("owner/repo (auto from git)", 1, window, cx);
        let github_repo_events = cx.subscribe_in(
            &github_repo_input,
            window,
            |this, _, event: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    this.load_github_hub(cx);
                }
            },
        );
        let github_issue_title = input("Issue title…", 1, window, cx);
        let github_issue_body = input("Describe the issue (Markdown supported)…", 6, window, cx);
        let github_pr_review_input = input(
            "Write a GitHub PR review comment (Markdown)…",
            3,
            window,
            cx,
        );
        let team_input = input(
            "Message the team… @mention a bot for a live reply (Enter sends)",
            3,
            window,
            cx,
        );
        let team_input_events = cx.subscribe_in(
            &team_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { shift: false, .. } => {
                    this.send_team_message(window, cx);
                }
                InputEvent::Change => {
                    cx.notify();
                }
                _ => {}
            },
        );
        let auto_title_input = input("Job title (e.g. Nightly Test & Audit)", 1, window, cx);
        let auto_desc_input = input("Instructions for the bot on each run…", 4, window, cx);
        let auto_cron_input = input("5-field cron (e.g. 0 9 * * *)", 1, window, cx);
        let auto_tz_input = input("Timezone (e.g. UTC, America/Denver)", 1, window, cx);
        let thread_search = input("Search chats…", 1, window, cx);
        let thread_search_events = cx.subscribe_in(
            &thread_search,
            window,
            |_this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            },
        );
        let chat_title_input = input("Chat title…", 1, window, cx);
        let chat_title_events = cx.subscribe_in(
            &chat_title_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    this.commit_chat_title(window, cx);
                }
            },
        );
        let installed_ext_query = input("Filter installed extensions…", 1, window, cx);
        let installed_ext_query_events = cx.subscribe_in(
            &installed_ext_query,
            window,
            |_this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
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
        let skill_repo_input = input(
            "GitHub skill repo (owner/repo) — Enter to review",
            1,
            window,
            cx,
        );
        let skill_repo_events = cx.subscribe_in(
            &skill_repo_input,
            window,
            |this, _, event: &InputEvent, _window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    this.preview_velum_skill(cx);
                }
            },
        );
        let skill_search_input = input("Search GitHub for Velum skills… — Enter", 1, window, cx);
        let skill_search_events = cx.subscribe_in(
            &skill_search_input,
            window,
            |this, _, event: &InputEvent, _window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    this.search_github_skills(cx);
                }
            },
        );
        let skill_local_name = input(
            "Local skill name (e.g. Rust Review Checklist)",
            1,
            window,
            cx,
        );
        let skill_local_desc = input(
            "Short description of when the agent should use it",
            1,
            window,
            cx,
        );
        let skill_local_body = input("Markdown instructions for the agent…", 8, window, cx);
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
        let (ext_host, mut ext_host_rx) =
            ext_host::ExtHostManager::new(PathBuf::from(&initial_workspace));
        let (colab_mcp, mut colab_ui_rx) = colab_mcp::ColabMcpBridge::new(ext_host.clone());
        colab_mcp::register_active_bridge(&colab_mcp);
        backend::register_colab_handler(colab_mcp.into_handler());
        let (ui_tx, mut ui_rx) = futures::channel::mpsc::unbounded::<(
            String,
            PathBuf,
            serde_json::Value,
            std::sync::mpsc::Sender<Result<serde_json::Value, String>>,
        )>();
        backend::register_ui_handler(std::sync::Arc::new(move |tool, ws, args| {
            let (reply_tx, reply_rx) = std::sync::mpsc::channel();
            ui_tx
                .unbounded_send((tool.to_owned(), ws.to_path_buf(), args.clone(), reply_tx))
                .map_err(|_| "VelumCode UI window is closed.".to_string())?;
            reply_rx
                .recv_timeout(std::time::Duration::from_secs(10))
                .map_err(|_| "VelumCode UI bridge timed out.".to_string())?
        }));
        let ui_bridge_pump = cx.spawn_in(window, async move |this, cx| {
            while let Some((tool, ws, args, reply_tx)) = futures::StreamExt::next(&mut ui_rx).await
            {
                let res = this.update_in(cx, |this, window, cx| {
                    this.handle_ui_bridge_call(&tool, &ws, &args, window, cx)
                });
                let reply = match res {
                    Ok(r) => r,
                    Err(_) => Err("VelumCode workspace closed.".to_string()),
                };
                let _ = reply_tx.send(reply);
            }
        });
        let ext_host_pump = cx.spawn_in(window, async move |this, cx| {
            while let Some(ev) = futures::StreamExt::next(&mut ext_host_rx).await {
                let alive = this.update_in(cx, |this, window, cx| {
                    this.handle_ext_host_event(ev, window, cx);
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        let colab_ui_pump = cx.spawn(async move |this, cx| {
            while let Some(ev) = futures::StreamExt::next(&mut colab_ui_rx).await {
                let alive = this.update(cx, |this, cx| match ev {
                    colab_mcp::ColabUiEvent::Changed => {
                        cx.notify();
                    }
                    colab_mcp::ColabUiEvent::AutoShutdown { labels } => {
                        this.notebook.update(cx, |nb, cx| nb.disconnect_kernel(cx));
                        this.notifications.push(Notification {
                            tab: None,
                            text: format!(
                                "Auto-stopped idle Colab runtime(s) to save credits: {}",
                                labels.join(", ")
                            ),
                            error: false,
                        });
                        this.refresh_colab_hub(cx);
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        let ext_input_field = input("Enter value — Enter confirms", 1, window, cx);
        let ext_input_events = cx.subscribe_in(
            &ext_input_field,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    this.submit_ext_input_box(window, cx);
                }
            },
        );
        let bot_studio = workspace::BotStudioState::new(window, cx);
        let colab_url_input = input(
            "Direct Jupyter / Colab Runtime URL (e.g. http://127.0.0.1:8888/?token=…) — Enter",
            1,
            window,
            cx,
        );
        let colab_url_events = cx.subscribe_in(
            &colab_url_input,
            window,
            |this, _, event: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    this.connect_colab_direct_url(cx);
                }
            },
        );
        let colab_node_available = ext_host::resolve_node_binary().is_some();
        let notebook = cx.new(|cx| notebook::NotebookPanel::new(13., window, cx));
        let notebook_events = cx.subscribe_in(
            &notebook,
            window,
            |this, _, event: &notebook::NotebookEvent, window, cx| {
                this.handle_notebook_event(event, window, cx);
            },
        );
        let gojo_hub = workspace::GojoHubState::new(window, cx);
        let beads_hub = workspace::BeadsHubState::new(window, cx);
        let gojo_filter_obs =
            cx.subscribe(&gojo_hub.tree_filter_input, |_, _, _: &InputEvent, cx| {
                cx.notify();
            });
        let gojo_poll_pump = cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(3))
                .await;
            let alive = this.update(cx, |this, cx| {
                if this.view == ViewKind::Gojo && this.gojo_hub.live_poll {
                    this.refresh_gojo_hub(false, cx);
                }
            });
            if alive.is_err() {
                break;
            }
        });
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
        let preview_events = cx.subscribe_in(
            &preview,
            window,
            |this, _, event: &PreviewEvent, window, cx| match event {
                PreviewEvent::Close => {
                    this.preview_open = false;
                    this.preview.update(cx, |p, cx| {
                        p.stop_audio(cx);
                        p.set_obscured(true, cx);
                    });
                    cx.notify();
                }
                PreviewEvent::OpenExternalUrl(target) => {
                    if !crate::workspace::open_external_url(target) {
                        this.push(
                            this.active,
                            Entry::Notice {
                                text: format!("Blocked unsupported external URL: {target}").into(),
                                error: true,
                            },
                            cx,
                        );
                    }
                }
                PreviewEvent::OpenLocalFile(path) => {
                    if path.is_file() {
                        if let Some(app) = this.app_handle() {
                            let _ = backend::open_path(&app, &path.display().to_string());
                        }
                    }
                }
                PreviewEvent::OpenInEditor(path) => {
                    this.open_in_editor(path.clone(), None, None, window, cx);
                }
                PreviewEvent::AttachSnapshotToAgent(path) => {
                    this.attach_context_path(path.display().to_string());
                    this.reveal_agent_dock();
                    this.toast(
                        "Attached WebGPU snapshot to Agent context.",
                        workspace::ToastKind::Success,
                        cx,
                    );
                    cx.notify();
                }
                PreviewEvent::CriticSnapshotToAgent {
                    snapshot_path,
                    model_path,
                    model_stats,
                } => {
                    let snap_str = snapshot_path.display().to_string();
                    this.attach_context_path(snap_str.clone());
                    this.reveal_agent_dock();
                    let model_info = model_path
                        .as_ref()
                        .map(|p| format!("Model: `{}`", p.display()))
                        .unwrap_or_else(|| "Model: Active 3D Viewport".into());
                    let stats_info = model_stats
                        .as_ref()
                        .map(|s| format!("\nMesh Stats: {s}"))
                        .unwrap_or_default();
                    let prompt = format!(
                        "[Forge Visual Critic Review]\n{model_info}{stats_info}\nViewport Snapshot: `{snap_str}`\n\nCritique the 3D asset's silhouette, proportions, PBR materials, topology, and shading from this live viewport capture. Identify concrete visual defects and propose exact Blender/Forge script edits to improve it."
                    );
                    this.composer.update(cx, |s, cx| {
                        s.set_value(prompt, window, cx);
                        s.focus(window, cx);
                    });
                    this.toast(
                        "Captured 3D snapshot & loaded Forge Visual Critic prompt into Agent Dock.",
                        workspace::ToastKind::Success,
                        cx,
                    );
                    cx.notify();
                }
            },
        );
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
                DiffPanelEvent::WorkingTreeChanged => {
                    this.explorer.update(cx, |e, cx| e.refresh(cx));
                    this.editor
                        .update(cx, |e, cx| e.reload_changed_from_disk(window, cx));
                    this.editor_split
                        .update(cx, |e, cx| e.reload_changed_from_disk(window, cx));
                    this.load_branch(cx);
                }
                DiffPanelEvent::DraftCommitWithAgent(prompt) => {
                    this.send_automated_prompt(prompt.clone(), window, cx);
                }
                DiffPanelEvent::SwitchWorkspace(path) => {
                    let dir = path.to_string_lossy().into_owned();
                    this.switch_workspace_to(dir, cx);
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
                SearchEvent::RequestReplace { paths, is_all } => {
                    let mut dirty = this.editor.read(cx).dirty_tab_paths();
                    dirty.extend(this.editor_split.read(cx).dirty_tab_paths());
                    let paths = paths.clone();
                    let is_all = *is_all;
                    cx.spawn(async move |this, cx| {
                        let _ = this.update(cx, |this, cx| {
                            this.search_panel
                                .update(cx, |s, cx| s.execute_replace(paths, is_all, dirty, cx));
                        });
                    })
                    .detach();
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
                    this.attach_context_path(path.display().to_string());
                    this.reveal_agent_dock();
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

        // Register the exact GPUI HWND before spawning tray so show/hide & close never miss.
        tray::register_main_window(window);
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
                let found = list.iter().filter(|p| p.installed).count();
                let total = list.len();
                this.provider_list = Some(list);
                this.bootstrap.complete_stage(
                    bootstrap::BootStage::Providers,
                    format!("{found}/{total} CLIs"),
                );
                this.preload_installed_providers(cx);
                cx.notify();
            });
        })
        .detach();

        let (ready, mut events) = backend::start();
        cx.spawn(async move |this, cx| {
            let Ok(app) = ready.await else {
                let _ = this.update(cx, |this, cx| {
                    let msg = "The agent backend stopped during startup.";
                    this.backend = Backend::Failed(msg.into());
                    this.bootstrap
                        .fail_stage(bootstrap::BootStage::Backend, msg);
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
            let mut pending_deltas: Vec<PendingDelta> = Vec::new();
            while let Some(first) = futures::StreamExt::next(&mut events).await {
                let mut immediate: Vec<CoalescedEvent> = Vec::new();
                coalesce_event(first, &mut pending_deltas, &mut immediate);
                drain_coalesced_events(&mut events, 255, &mut pending_deltas, &mut immediate);
                if !pending_deltas.is_empty() && immediate.is_empty() {
                    let elapsed = last_delta_flush.elapsed();
                    let min_interval = std::time::Duration::from_millis(28);
                    if elapsed < min_interval {
                        cx.background_executor().timer(min_interval - elapsed).await;
                        drain_coalesced_events(
                            &mut events,
                            256,
                            &mut pending_deltas,
                            &mut immediate,
                        );
                    }
                }
                if !pending_deltas.is_empty() {
                    flush_pending_deltas(&mut pending_deltas, &mut immediate);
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
                            CoalescedEvent::RemoteChanged => {
                                this.sync_remote_snapshot(cx);
                            }
                            CoalescedEvent::AutomationChanged => {
                                if matches!(this.view, ViewKind::Automations | ViewKind::Team)
                                    || this.automation_view.is_none()
                                {
                                    this.load_automations(cx);
                                }
                            }
                            CoalescedEvent::TeamChanged => {
                                this.load_team(cx);
                            }
                            CoalescedEvent::ConvoyView(view) => {
                                if crate::workspace::same_workspace(
                                    &view.workspace,
                                    &this.workspace_path(),
                                ) {
                                    // Output-only changes require no disk, cache or policy refresh.
                                    let output_only =
                                        this.beads_hub.convoy_run.as_ref().is_some_and(|prev| {
                                            convoy_view_is_output_only_delta(prev, &view)
                                        });
                                    if !view.waves.is_empty() {
                                        this.beads_hub.dag_waves = view.waves.clone();
                                    }
                                    this.beads_hub.convoy_run = Some(*view);
                                    if output_only {
                                        this.sync_beads_elapsed_ticker(cx);
                                        cx.notify();
                                    } else {
                                        this.refresh_beads_hub(cx);
                                        this.sync_beads_elapsed_ticker(cx);
                                    }
                                }
                            }
                            CoalescedEvent::BeadsChanged(ws) => {
                                if crate::workspace::same_workspace(&ws, &this.workspace_path()) {
                                    this.refresh_beads_hub(cx);
                                    this.sync_beads_elapsed_ticker(cx);
                                }
                            }
                            CoalescedEvent::BeadsConvoyChanged => {
                                this.refresh_beads_hub(cx);
                                this.sync_beads_elapsed_ticker(cx);
                            }
                            CoalescedEvent::BotsChanged => {
                                this.load_bots(cx);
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

        let (prefs_tx, prefs_rx) =
            std::sync::mpsc::channel::<(backend::AppHandle, serde_json::Value)>();
        let _ = std::thread::Builder::new()
            .name("velum-prefs-save".into())
            .spawn(move || {
                while let Ok(mut latest) = prefs_rx.recv() {
                    while let Ok(next) = prefs_rx.try_recv() {
                        latest = next;
                    }
                    let _ = backend::save_shell_preferences(&latest.0, latest.1);
                }
            });
        let has_gojo_place_file = PathBuf::from(&initial_workspace)
            .join("place.json")
            .is_file();

        let (cached_catalogs, catalog_stale) = load_catalog_cache();
        let mut this = Self {
            threads: Vec::new(),
            active: 0,
            sidebar_open: true,
            sidebar_mode: SidebarMode::Files,
            agent_dock_open: true,
            studio_agent_dock_override: None,
            view: ViewKind::Editor,
            view_gen: 0,
            bootstrap: bootstrap::BootstrapState::new(),
            _bootstrap_tick: None,
            workspace_override: None,
            lsp: lsp_manager,
            editor,
            notebook,
            ext_host,
            colab_mcp,
            _ext_host_pump: ext_host_pump,
            _colab_ui_pump: colab_ui_pump,
            colab_stopping: false,
            ext_status_items: Vec::new(),
            ext_progress: None,
            ext_commands: Vec::new(),
            kernel_picker_open: false,
            kernel_picker_loading: false,
            kernel_listing: ext_host::JupyterListing::default(),
            kernel_picker_error: None,
            ext_quick_pick: None,
            ext_input_box: None,
            ext_input_field,
            ext_message: None,
            colab_url_input,
            colab_node_available,
            editor_split,
            editor_split_open: false,
            focused_editor: EditorGroup::Primary,
            format_on_save: false,
            soft_wrap: false,
            tab_size: 4,
            auto_save: false,
            editor_font_size: 13.,
            preview,
            preview_open: false,
            ext_webview_panel: None,
            gojo_hub,
            _gojo_poll_pump: gojo_poll_pump,
            beads_hub,
            diff_panel,
            explorer,
            search_panel,
            lsp_errors: 0,
            lsp_warnings: 0,
            _lsp_diag_pump: lsp_diag_pump,
            quick_open_open: false,
            quick_open_query,
            quick_open_loading: false,
            file_index_in_flight: false,
            file_index_dirty: false,
            branch_load_in_flight: false,
            branch_load_dirty: false,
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
            extensions_tab: ExtensionsTab::VelumMarket,
            extensions_query,
            installed_ext_query,
            expanded_extension_id: None,
            pending_runtime_ext_enable: None,
            ext_readme_cache: HashMap::new(),
            extensions_results: Vec::new(),
            extensions_loading: false,
            extensions_loaded_once: false,
            extensions_installing: HashSet::new(),
            extensions_notice: None,
            velum_plugins: Vec::new(),
            plugin_catalog: None,
            plugin_repo_input,
            plugin_preview: None,
            plugin_busy: false,
            velum_skills: Vec::new(),
            skill_catalog: None,
            skill_github_results: Vec::new(),
            skill_preview: None,
            skill_busy: false,
            skill_repo_input,
            skill_search_input,
            skill_local_name,
            skill_local_desc,
            skill_local_body,
            skill_local_open: false,
            branch_menu_open: false,
            branches: Vec::new(),
            branch_input,
            branch_error: None,
            toolchains: Vec::new(),
            toolchain_installing: HashSet::new(),
            toolchain_notice: None,
            toolchain_banner_dismissed: HashSet::new(),
            gojo_installed: crate::backend::gojo_plugin_installed(),
            has_gojo_place_file,
            gojo_busy: false,
            gojo_notice: None,
            forge_report: None,
            title_tools_menu_open: false,
            activity_more_menu_open: false,
            saved_primary_tabs: Vec::new(),
            saved_split_tabs: Vec::new(),
            saved_drafts: HashMap::new(),
            todos_expanded: false,
            inline_edit_open: false,
            inline_edit_input,
            inline_edit_target: None,
            inline_edit_pending_ref: None,
            inline_edit_pending_before: None,
            inline_edit_diff_ready: None,
            inline_edit_review: None,
            bottom_drawer_tab: BottomDrawerTab::Terminal,
            problem_jump_index: 0,
            goto_line_open: false,
            goto_line_query,
            modal_selected_index: 0,
            modal_scroll: ScrollHandle::new(),
            settings_query,
            settings_category: SettingsCategory::Appearance,
            settings_expanded_provider: None,
            settings_github_expanded: false,
            auth_overview: backend::ProviderAuthOverview::default(),
            auth_loading: false,
            auth_busy: false,
            auth_notice: None,
            active_oauth: None,
            auth_code_input,
            subq_key_input,
            github_pat_input,
            github_tab: workspace::GitHubHubTab::Pulls,
            github_filter: workspace::GitHubStateFilter::Open,
            github_loading: false,
            github_creating: false,
            github_profile: None,
            github_repo: None,
            github_pulls: Vec::new(),
            github_issues: Vec::new(),
            github_error: None,
            github_notice: None,
            github_repo_input,
            github_issue_title,
            github_issue_body,
            github_pr_diff_open: None,
            github_pr_diff_text: None,
            github_pr_diff_loading: false,
            github_pr_review_input,
            github_pr_review_busy: false,
            remote_status: None,
            remote_usb_devices: Vec::new(),
            remote_invite: None,
            remote_busy: false,
            remote_notice: None,
            remote_ui: Default::default(),
            automation_view: None,
            auto_loading: false,
            auto_busy: false,
            auto_notice: None,
            auto_create_open: false,
            auto_selected_bot: None,
            auto_cron_preview: Vec::new(),
            auto_title_input,
            auto_desc_input,
            auto_cron_input,
            auto_tz_input,
            team_view_data: None,
            team_loading: false,
            team_notice: None,
            team_filter: workspace::TeamFilter::Chat,
            team_input,
            team_seen_id: None,
            team_seen_initialized: false,
            team_scroll: ScrollHandle::new(),
            team_last_id: None,
            team_confirm_clear: false,
            team_overview_open: true,
            team_bot_filter: None,
            team_req_gen: 0,
            tools_permissions: backend::ToolBridgePermissions::default(),
            tools_status: None,
            workspace_access: None,
            diagnostics_json: None,
            tools_loading: false,
            tools_notice: None,
            thread_search,
            chats_search_open: false,
            chats_filter: ChatsFilter::All,
            chats_device_collapsed: false,
            chats_agent_collapsed: false,
            chat_title_editing: false,
            chat_title_input,
            sidebar_width: 250.,
            agent_width: 430.,
            terminal_height: 280.,
            terminal_maximized: false,
            recent_workspaces: vec![initial_workspace.clone()],
            synced_workspace: initial_workspace,
            workspace_menu_open: false,
            fs_tx,
            fs_watcher,
            _fs_watcher_pump: fs_watcher_pump,
            auto_check_updates: true,
            update_state: updater::UpdateState::Idle,
            checkpoints: checkpoints::CheckpointStore::new(),
            checkpoint_banner_dismissed: false,
            checkpoint_review_expanded: false,
            quick_fix_open: false,
            quick_fix_loading: false,
            quick_fix_items: Vec::new(),
            references_open: false,
            references_loading: false,
            references_items: Vec::new(),
            problems_filter: ProblemsFilter::All,
            transcript,
            composer,
            backend: Backend::Starting,
            automation_approvals: HashMap::new(),
            yolo: false,
            provider: Provider::default(),
            options: RunOptions::default(),
            catalogs: cached_catalogs,
            catalog_stale,
            catalog_loading: HashSet::new(),
            provider_quotas: HashMap::new(),
            provider_quota_loading: HashSet::new(),
            provider_list: None,
            model_menu: false,
            model_preview: None,
            usage_menu: false,
            skills_menu: false,
            thread_picker_open: false,
            suggestion_ix: 0,
            suggestion_dismissed: false,
            queue_edit: None,
            history: Vec::new(),
            board: None,
            bots_view: None,
            bot_studio,
            memory_view: None,
            panel_error: None,
            pending_bot: None,
            card_title,
            memory_query,
            memory_title,
            memory_body,
            palette_query,
            question_input,
            selected_note: None,
            notifications: Vec::new(),
            toasts: Vec::new(),
            next_toast_id: 0,
            focus_handle: cx.focus_handle(),
            palette_open: false,
            notifications_open: false,
            more_menu: false,
            branch: String::new(),
            terminal: None,
            terminal_open: false,
            _terminal_events: None,
            _status_timer: None,
            beads_elapsed_tick: None,
            prefs_tx,
            window_handle: window.window_handle(),
            _tray: tray,
            _ui_bridge_pump: ui_bridge_pump,
            market_filter: None,
            profile_mem_input: input(
                "Add a durable fact (e.g. 'Prefer concise Rust diffs')",
                1,
                window,
                cx,
            ),
            gw_name_input: input("Gateway name (e.g. Team Discord)", 1, window, cx),
            gw_secret_input: input(
                "Webhook URL (Discord/Slack) or Telegram Bot Token",
                1,
                window,
                cx,
            ),
            gw_kind: backend::GatewayKind::Discord,
            gw_email_provider: backend::EmailProvider::Gmail,
            gw_email_client_id_input: input(
                "Email OAuth client_id (your Google Cloud / Azure app)",
                1,
                window,
                cx,
            ),
            gw_email_client_secret_input: input(
                "OAuth client secret (if required by your app registration)",
                1,
                window,
                cx,
            ),
            gw_email_sign_in: None,
            gw_notice: None,
            email_hub: workspace::EmailHubState::new(window, cx),
            wh_name_input: input("Webhook route name (e.g. GitHub CI Alert)", 1, window, cx),
            routine_name_input: input("Routine name (e.g. Morning Health Check)", 1, window, cx),
            routine_cron_input: input("Cron (e.g. 0 9 * * 1-5)", 1, window, cx),
            routine_tz_input: input("Timezone (e.g. America/New_York)", 1, window, cx),
            routine_prompt_input: input(
                "What should this routine check and report?",
                2,
                window,
                cx,
            ),
            routine_auto_approve: false,
            routine_expanded_notepad: None,
            _subscriptions: vec![
                send_on_enter,
                transcript_events,
                card_on_enter,
                memory_on_enter,
                palette_events,
                quick_open_events,
                symbol_picker_events,
                branch_input_events,
                settings_query_events,
                auth_code_events,
                subq_key_events,
                github_pat_events,
                github_repo_events,
                team_input_events,
                thread_search_events,
                chat_title_events,
                installed_ext_query_events,
                inline_edit_events,
                goto_line_events,
                extensions_query_events,
                plugin_repo_events,
                skill_repo_events,
                skill_search_events,
                editor_events,
                notebook_events,
                ext_input_events,
                colab_url_events,
                editor_split_events,
                preview_events,
                gojo_filter_obs,
                diff_events,
                search_events,
                explorer_events,
            ],
        };
        let shell_detail = if this.installed_extensions.is_empty() {
            "DX12 · 36 grammars".to_owned()
        } else {
            format!("DX12 · {} ext", this.installed_extensions.len())
        };
        this.bootstrap
            .complete_stage(bootstrap::BootStage::Shell, shell_detail);
        this.start_bootstrap_ticker(cx);
        this.load_branch(cx);
        this.refresh_file_index(cx);
        this.scan_toolchains(cx);
        this.refresh_beads_hub(cx);
        this.sync_beads_elapsed_ticker(cx);
        this
    }

    /// Keeps a lightweight 1-second elapsed-time ticker running strictly while
    /// an autonomous Beads convoy is active; drops the task immediately when
    /// paused or finished so idle CPU/GPU stays at 0%.
    pub(crate) fn sync_beads_elapsed_ticker(&mut self, cx: &mut Context<Self>) {
        let convoy_is_running = self
            .beads_hub
            .convoy_run
            .as_ref()
            .is_some_and(|r| r.status == "running");
        if !convoy_is_running {
            self.beads_elapsed_tick = None;
            return;
        }
        if self.beads_elapsed_tick.is_some() {
            return;
        }
        self.beads_elapsed_tick = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(1))
                .await;
            let keep_going = this.update(cx, |this, cx| {
                let running = this
                    .beads_hub
                    .convoy_run
                    .as_ref()
                    .is_some_and(|r| r.status == "running");
                if !running {
                    this.beads_elapsed_tick = None;
                    return false;
                }
                cx.notify();
                true
            });
            match keep_going {
                Ok(true) => continue,
                _ => break,
            }
        }));
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.bootstrap.is_active() {
            self.bootstrap.mark_frame_rendered();
        }
        // Once this frame is drawn, take focus back if it sits outside the
        // drawn tree: after launch, or when a closed dialog's input still
        // holds it. Checked after the draw, since `contains_focused` reads
        // the last rendered frame.
        let focus = self.focus_handle.clone();
        window.defer(cx, move |window, cx| {
            if !focus.contains_focused(window, cx) {
                window.focus(&focus, cx);
            }
        });
        let preview_obscured =
            !self.preview_open || self.view != ViewKind::Editor || self.has_any_overlay_open();
        self.preview
            .update(cx, |p, cx| p.set_obscured(preview_obscured, cx));

        let center: AnyElement = match self.view {
            ViewKind::Dashboard => v_flex()
                .size_full()
                .child(self.dashboard_panel(cx))
                .into_any_element(),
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
            ViewKind::Notebook => div()
                .size_full()
                .child(self.notebook.clone())
                .into_any_element(),
            ViewKind::Colab => v_flex()
                .size_full()
                .child(self.colab_panel(cx))
                .into_any_element(),
            ViewKind::Gojo => v_flex()
                .size_full()
                .child(self.gojo_panel(cx))
                .into_any_element(),
            ViewKind::Beads => v_flex()
                .size_full()
                .child(self.beads_panel(cx))
                .into_any_element(),
            ViewKind::Email => v_flex()
                .size_full()
                .child(self.email_panel(cx))
                .into_any_element(),
            ViewKind::GitHub => v_flex()
                .size_full()
                .child(self.github_panel(cx))
                .into_any_element(),
            ViewKind::Diff => div()
                .size_full()
                .child(self.diff_panel.clone())
                .into_any_element(),
            ViewKind::Chat => self.agent_panel(window, cx),
            ViewKind::Kanban => v_flex()
                .size_full()
                .child(self.kanban_panel(cx))
                .into_any_element(),
            ViewKind::Automations => v_flex()
                .size_full()
                .child(self.automations_panel(cx))
                .into_any_element(),
            ViewKind::Bots => v_flex()
                .size_full()
                .child(self.bots_studio_panel(cx))
                .into_any_element(),
            ViewKind::Team => v_flex()
                .size_full()
                .child(self.team_panel(cx))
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
        let center: AnyElement = if matches!(self.view, ViewKind::Editor) {
            center
        } else {
            motion::view_enter(
                ("view-enter", self.view_gen),
                div().size_full().child(center),
            )
            .into_any_element()
        };
        let show_sidebar = self.sidebar_open && !self.view.is_studio_panel();
        let show_agent_dock = self.is_agent_dock_visible();
        let bottom_visible = self.terminal_open
            && (self.bottom_drawer_tab == BottomDrawerTab::Problems || self.terminal.is_some());
        let bottom_drawer_el: AnyElement = if bottom_visible {
            self.render_bottom_drawer(cx)
        } else {
            div().into_any_element()
        };

        let main_row = h_resizable("workspace-h-split")
            .child(
                resizable_panel()
                    .size(px(self.sidebar_width))
                    .size_range(px(180.)..px(480.))
                    .fixed()
                    .visible(show_sidebar)
                    .child(self.sidebar(cx)),
            )
            .child(
                resizable_panel()
                    .size_range(px(320.)..Pixels::MAX)
                    .child(center),
            )
            .child(
                resizable_panel()
                    .size(px(self.agent_width))
                    .size_range(px(280.)..px(780.))
                    .fixed()
                    .visible(show_agent_dock)
                    .child(self.agent_panel(window, cx)),
            );

        let effective_term_height = if self.terminal_maximized {
            560.
        } else {
            self.terminal_height
        };
        let body: AnyElement = v_resizable("workspace-v-split")
            .child(
                resizable_panel()
                    .size_range(px(220.)..Pixels::MAX)
                    .child(main_row),
            )
            .child(
                resizable_panel()
                    .size(px(effective_term_height))
                    .size_range(px(140.)..px(760.))
                    .fixed()
                    .visible(bottom_visible)
                    .child(bottom_drawer_el),
            )
            .into_any_element();

        v_flex()
            .relative()
            .size_full()
            .bg(c::bg())
            .text_color(c::text())
            .track_focus(&self.focus_handle)
            .capture_key_down(cx.listener(Self::handle_modal_capture_key))
            .on_action(cx.listener(|this, _: &NewChat, window, cx| {
                this.start_new_chat(window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &ToggleTerminal, window, cx| {
                    this.toggle_terminal(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &NewTerminalTab, window, cx| {
                this.new_terminal_tab(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
                this.toggle_sidebar(cx);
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
            .on_action(cx.listener(|this, _: &SwitchWorkspace, window, cx| {
                this.toggle_workspace_menu(window, cx);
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
                if this.is_terminal_focused(window, cx) {
                    if let Some(dock) = &this.terminal {
                        dock.update(cx, |d, cx| d.toggle_find(window, cx));
                    }
                    return;
                }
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
                if !this.is_terminal_focused(window, cx) {
                    this.send_selection_to_agent(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &OpenInlineEdit, window, cx| {
                if this.is_terminal_focused(window, cx) {
                    return;
                }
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
                if !this.is_terminal_focused(window, cx) && this.view == ViewKind::Editor {
                    this.rename_symbol(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &QuickFix, window, cx| {
                if !this.is_terminal_focused(window, cx) && this.view == ViewKind::Editor {
                    this.open_quick_fix(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &GoToDefinitionKey, window, cx| {
                if !this.is_terminal_focused(window, cx) && this.view == ViewKind::Editor {
                    this.go_to_definition_key(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &NextProblem, window, cx| {
                this.jump_workspace_problem(true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PrevProblem, window, cx| {
                this.jump_workspace_problem(false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FindReferences, window, cx| {
                if !this.is_terminal_focused(window, cx) && this.view == ViewKind::Editor {
                    this.open_references(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &TriggerSignatureHelp, window, cx| {
                if !this.is_terminal_focused(window, cx) && this.view == ViewKind::Editor {
                    this.active_editor()
                        .update(cx, |e, cx| e.trigger_signature_help(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &OpenProblems, window, cx| {
                this.toggle_problems_panel(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleLineComment, window, cx| {
                if !this.is_terminal_focused(window, cx) && this.view == ViewKind::Editor {
                    this.active_editor()
                        .update(cx, |e, cx| e.toggle_line_comment(window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &MoveLineUp, window, cx| {
                if !this.is_terminal_focused(window, cx) && this.view == ViewKind::Editor {
                    this.active_editor()
                        .update(cx, |e, cx| e.move_lines_active(true, window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &MoveLineDown, window, cx| {
                if !this.is_terminal_focused(window, cx) && this.view == ViewKind::Editor {
                    this.active_editor()
                        .update(cx, |e, cx| e.move_lines_active(false, window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &DeleteLine, window, cx| {
                if !this.is_terminal_focused(window, cx) && this.view == ViewKind::Editor {
                    this.active_editor()
                        .update(cx, |e, cx| e.delete_lines_active(window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &DuplicateLine, window, cx| {
                if !this.is_terminal_focused(window, cx) && this.view == ViewKind::Editor {
                    this.active_editor()
                        .update(cx, |e, cx| e.duplicate_lines_active(window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &SelectNextOccurrence, window, cx| {
                if !this.is_terminal_focused(window, cx) && this.view == ViewKind::Editor {
                    this.active_editor()
                        .update(cx, |e, cx| e.select_next_occurrence(window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &NextHunk, window, cx| {
                if !this.is_terminal_focused(window, cx) && this.view == ViewKind::Editor {
                    this.active_editor()
                        .update(cx, |e, cx| e.jump_hunk(true, window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &PrevHunk, window, cx| {
                if !this.is_terminal_focused(window, cx) && this.view == ViewKind::Editor {
                    this.active_editor()
                        .update(cx, |e, cx| e.jump_hunk(false, window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &SaveFile, window, cx| {
                this.save_active_file(window, cx);
            }))
            .on_action(cx.listener(|this, _: &SaveAllFiles, _, cx| {
                this.save_all_files(cx);
            }))
            .on_action(cx.listener(|this, _: &CloseEditorTab, window, cx| {
                if !this.is_terminal_focused(window, cx) && this.view == ViewKind::Editor {
                    this.active_editor()
                        .update(cx, |e, cx| e.close_active(window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &ReopenClosedTab, window, cx| {
                this.reopen_closed_tab(window, cx);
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
            .on_action(cx.listener(|this, _: &OpenSettings, _, cx| {
                this.open_view(ViewKind::Settings, cx);
            }))
            .child(self.title_bar(window, cx))
            .children(self.update_prompt(cx))
            .child(
                h_flex()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(self.activity_bar(cx))
                    .child(div().flex_1().min_w_0().h_full().child(body))
                    // Background work (backend start, registry, installs) shows
                    // as a sweep along the top edge, over the content.
                    .when(self.background_busy(), |d| {
                        d.child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .right_0()
                                .child(motion::sweep_line("global-busy", c::accent())),
                        )
                    })
                    .child(self.toast_layer(cx)),
            )
            .child(self.status_bar(cx))
            .child(self.quick_open_panel(cx))
            .child(self.symbol_picker_panel(cx))
            .child(self.branch_menu_panel(cx))
            .child(self.title_tools_menu_panel(cx))
            .child(self.activity_more_menu_panel(cx))
            .child(self.inline_edit_panel(cx))
            .child(self.goto_line_panel(cx))
            .child(self.quick_fix_panel(cx))
            .child(self.references_panel(cx))
            .child(self.workspace_menu_panel(cx))
            .child(self.render_ext_host_overlays(cx))
            .child(self.palette_panel(cx))
            .child(self.notifications_panel(cx))
            .child(self.bootstrap_overlay(window, cx))
    }
}

impl Workspace {
    fn open_preview_target(&mut self, target: &str, window: &mut Window, cx: &mut Context<Self>) {
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return;
        }
        self.view = ViewKind::Editor;
        self.preview_open = true;
        if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            let url = preview::normalize_url(trimmed);
            self.preview.update(cx, |p, cx| p.open_web(url, window, cx));
        } else {
            let candidate = PathBuf::from(trimmed);
            let path = if candidate.is_absolute() {
                candidate
            } else {
                PathBuf::from(self.workspace_path()).join(candidate)
            };
            if preview::is_image_path(&path) {
                self.preview.update(cx, |p, cx| p.open_image(path, cx));
            } else if preview::is_audio_path(&path) {
                self.preview.update(cx, |p, cx| p.open_audio(path, cx));
            } else if preview::is_markdown_path(&path) {
                let src = std::fs::read_to_string(&path).unwrap_or_default();
                self.preview
                    .update(cx, |p, cx| p.open_markdown(path, src, cx));
            } else if preview::is_html_path(&path) {
                self.preview
                    .update(cx, |p, cx| p.open_html_file(&path, window, cx));
            } else {
                let url = preview::normalize_url(trimmed);
                self.preview.update(cx, |p, cx| p.open_web(url, window, cx));
            }
        }
        cx.notify();
    }

    fn handle_ui_bridge_call(
        &mut self,
        tool: &str,
        ws: &std::path::Path,
        args: &serde_json::Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<serde_json::Value, String> {
        match tool {
            "ui_focus_pane" => {
                let pane = args["pane"].as_str().unwrap_or("");
                match pane {
                    "explorer" => {
                        self.sidebar_open = true;
                        self.sidebar_mode = SidebarMode::Files;
                        self.show_view(ViewKind::Editor, cx);
                    }
                    "search" => {
                        self.sidebar_open = true;
                        self.sidebar_mode = SidebarMode::Search;
                        self.show_view(ViewKind::Editor, cx);
                    }
                    "git" => self.show_view(ViewKind::Diff, cx),
                    "terminal" => {
                        self.bottom_drawer_tab = BottomDrawerTab::Terminal;
                        self.set_terminal_open(true, window, cx);
                    }
                    "preview" => {
                        self.view = ViewKind::Editor;
                        self.preview_open = true;
                    }
                    "dashboard" => self.show_view(ViewKind::Dashboard, cx),
                    "beads" => self.show_view(ViewKind::Beads, cx),
                    "email" => self.open_email_inbox(None, cx),
                    "forge" => self.open_forge_extension(cx),
                    "kanban" => self.show_view(ViewKind::Kanban, cx),
                    "bots" => self.show_view(ViewKind::Bots, cx),
                    "team" => self.show_view(ViewKind::Team, cx),
                    "memory" => self.show_view(ViewKind::Memory, cx),
                    "settings" => self.show_view(ViewKind::Settings, cx),
                    "editor" => self.show_view(ViewKind::Editor, cx),
                    other => return Err(format!("Unknown pane '{other}'.")),
                }
                if let Some(raw_path) = args["path"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let candidate = PathBuf::from(raw_path);
                    let full = if candidate.is_absolute() {
                        candidate
                    } else {
                        ws.join(candidate)
                    };
                    if full.is_file() {
                        let line = args["line"].as_u64().map(|n| n.min(u32::MAX as u64) as u32);
                        self.open_in_editor(full, line, Some(1), window, cx);
                    }
                }
                cx.notify();
                Ok(serde_json::json!({ "ok": true, "focused": pane }))
            }
            "ui_read_terminal" => {
                let limit = args["lines"].as_u64().unwrap_or(80) as usize;
                let lines = self
                    .terminal
                    .as_ref()
                    .map(|t| t.read(cx).recent_lines(limit, cx))
                    .unwrap_or_default();
                Ok(serde_json::json!({
                    "open": self.terminal_open,
                    "line_count": lines.len(),
                    "output": lines.join("\n"),
                }))
            }
            "ui_preview" => {
                let action = args["action"].as_str().unwrap_or("status");
                match action {
                    "open" => {
                        let target = args["target"]
                            .as_str()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .ok_or("ui_preview action='open' requires a 'target' path or URL.")?;
                        self.open_preview_target(target, window, cx);
                        Ok(serde_json::json!({ "ok": true, "open": true, "target": target }))
                    }
                    "close" => {
                        self.preview_open = false;
                        cx.notify();
                        Ok(serde_json::json!({ "ok": true, "open": false }))
                    }
                    "status" => {
                        let url = self.preview.read(cx).current_web_url();
                        Ok(serde_json::json!({ "open": self.preview_open, "url": url }))
                    }
                    other => Err(format!("Unknown ui_preview action '{other}'.")),
                }
            }
            other => Err(format!("Unknown UI bridge tool '{other}'.")),
        }
    }
}

enum ToolShellKind {
    CodeEdit {
        added: usize,
        removed: usize,
        diff: String,
    },
    Terminal {
        command: String,
    },
    Generic,
}

fn looks_like_unified_diff(text: &str) -> bool {
    let mut has_hunk = false;
    let mut has_change = false;
    for line in text.lines().take(80) {
        if line.starts_with("@@ ") || line.starts_with("diff --git ") || line.starts_with("--- ") {
            has_hunk = true;
        } else if (line.starts_with('+') && !line.starts_with("+++"))
            || (line.starts_with('-') && !line.starts_with("---"))
        {
            has_change = true;
        }
    }
    has_hunk && has_change
}

fn count_diff_stats(diff: &str) -> (usize, usize) {
    let mut added = 0usize;
    let mut removed = 0usize;
    for line in diff.lines() {
        if line.starts_with('+') && !line.starts_with("+++") {
            added += 1;
        } else if line.starts_with('-') && !line.starts_with("---") {
            removed += 1;
        }
    }
    (added, removed)
}

fn synthesize_patch_diff_from_json(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let val: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    if let Some(d) = val["diff"].as_str().filter(|s| !s.trim().is_empty()) {
        return Some(d.to_string());
    }
    let old_s = val["old_string"]
        .as_str()
        .or_else(|| val["oldText"].as_str())
        .or_else(|| val["old"].as_str());
    let new_s = val["new_string"]
        .as_str()
        .or_else(|| val["newText"].as_str())
        .or_else(|| val["new"].as_str());
    if old_s.is_some() || new_s.is_some() {
        let mut out = String::from("@@ edit @@\n");
        if let Some(old) = old_s {
            for line in old.lines() {
                out.push('-');
                out.push_str(line);
                out.push('\n');
            }
        }
        if let Some(new) = new_s {
            for line in new.lines() {
                out.push('+');
                out.push_str(line);
                out.push('\n');
            }
        }
        return Some(out);
    }
    if let Some(content) = val["content"].as_str().filter(|s| !s.is_empty()) {
        let mut out = String::from("@@ write @@\n");
        for line in content.lines().take(120) {
            out.push('+');
            out.push_str(line);
            out.push('\n');
        }
        return Some(out);
    }
    None
}

fn extract_shell_command(tool_target: Option<&str>, input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.starts_with('{') {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
            if let Some(cmd) = val["command"]
                .as_str()
                .or_else(|| val["cmd"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return cmd.to_string();
            }
        }
    }
    if let Some(t) = tool_target.map(str::trim).filter(|s| !s.is_empty()) {
        return t.to_string();
    }
    trimmed.lines().next().unwrap_or("").trim().to_string()
}

fn classify_tool_shell(
    tool_name: &str,
    tool_target: Option<&str>,
    is_edit_target: bool,
    input: &str,
    detail: &str,
) -> ToolShellKind {
    let low = tool_name.to_ascii_lowercase();
    let is_edit_name = is_edit_target
        || low.contains("patch")
        || low.contains("edit")
        || low.contains("write")
        || low.contains("replace")
        || low.contains("update_file")
        || low.contains("create_file");
    if looks_like_unified_diff(detail) {
        let (added, removed) = count_diff_stats(detail);
        return ToolShellKind::CodeEdit {
            added,
            removed,
            diff: detail.to_string(),
        };
    }
    if is_edit_name {
        if let Some(diff) = synthesize_patch_diff_from_json(detail)
            .or_else(|| synthesize_patch_diff_from_json(input))
        {
            let (added, removed) = count_diff_stats(&diff);
            return ToolShellKind::CodeEdit {
                added,
                removed,
                diff,
            };
        }
    }
    let is_shell_name = low.contains("terminal")
        || low.contains("shell")
        || low.contains("bash")
        || low.contains("exec")
        || low.contains("run")
        || low == "cmd"
        || low.contains("command")
        || low.contains("powershell");
    if is_shell_name {
        let command = extract_shell_command(tool_target, input);
        return ToolShellKind::Terminal { command };
    }
    ToolShellKind::Generic
}

fn render_code_edit_diff_shell(diff: &str, max_lines: usize) -> AnyElement {
    let all_lines: Vec<&str> = diff.lines().collect();
    let total = all_lines.len();
    let shown = all_lines.into_iter().take(max_lines);
    let mut rows = v_flex().w_full().font_family(MONO).text_meta();
    for line in shown {
        if line.starts_with("+++") || line.starts_with("---") || line.starts_with("diff --git") {
            continue;
        }
        if line.starts_with("@@") {
            rows = rows.child(
                div()
                    .w_full()
                    .px_2p5()
                    .py_0p5()
                    .bg(c::surface())
                    .text_caption()
                    .text_color(c::accent())
                    .child(line.to_string()),
            );
        } else if let Some(rest) = line.strip_prefix('+') {
            rows = rows.child(
                h_flex()
                    .w_full()
                    .px_2()
                    .gap_2()
                    .bg(c::green().opacity(0.12))
                    .child(
                        div()
                            .w(px(12.))
                            .flex_none()
                            .text_color(c::green())
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("+"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(c::text())
                            .child(rest.to_string()),
                    ),
            );
        } else if let Some(rest) = line.strip_prefix('-') {
            rows = rows.child(
                h_flex()
                    .w_full()
                    .px_2()
                    .gap_2()
                    .bg(c::red().opacity(0.12))
                    .child(
                        div()
                            .w(px(12.))
                            .flex_none()
                            .text_color(c::red())
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("-"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(c::text_muted())
                            .child(rest.to_string()),
                    ),
            );
        } else {
            let rest = line.strip_prefix(' ').unwrap_or(line);
            rows = rows.child(
                h_flex()
                    .w_full()
                    .px_2()
                    .gap_2()
                    .child(
                        div()
                            .w(px(12.))
                            .flex_none()
                            .text_color(c::text_subtle())
                            .child(" "),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(c::text_subtle())
                            .child(rest.to_string()),
                    ),
            );
        }
    }
    if total > max_lines {
        rows = rows.child(
            div()
                .w_full()
                .px_2p5()
                .py_1()
                .bg(c::surface())
                .border_t_1()
                .border_color(c::border())
                .text_caption()
                .text_color(c::text_subtle())
                .child(format!(
                    "… {} more lines (click to expand or open Diff)",
                    total - max_lines
                )),
        );
    }
    rows.into_any_element()
}

fn render_terminal_shell(command: &str, output: &str, max_lines: usize) -> AnyElement {
    let mut rows = v_flex().w_full().gap_0p5().font_family(MONO).text_meta();
    if !command.is_empty() {
        rows = rows.child(
            h_flex()
                .w_full()
                .px_2p5()
                .py_1()
                .gap_1p5()
                .bg(c::surface().opacity(0.55))
                .border_b_1()
                .border_color(c::border())
                .child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c::accent())
                        .child("$"),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(c::text())
                        .child(command.to_string()),
                ),
        );
    }
    if !output.is_empty() {
        let all_lines: Vec<&str> = output.lines().collect();
        let total = all_lines.len();
        let mut body = v_flex().w_full().px_2p5().py_1p5();
        for line in all_lines.into_iter().take(max_lines) {
            let low = line.to_ascii_lowercase();
            let color = if low.contains("error[")
                || low.starts_with("error:")
                || low.contains("failed")
                || low.contains("panicked")
            {
                c::red()
            } else if low.starts_with("warning:") || low.contains("warning[") {
                c::yellow()
            } else if low.contains("test result: ok")
                || low.trim_start().starts_with("finished ")
                || low.ends_with("... ok")
            {
                c::green()
            } else {
                c::text_muted()
            };
            body = body.child(div().w_full().text_color(color).child(line.to_string()));
        }
        if total > max_lines {
            body = body.child(
                div()
                    .pt_1()
                    .text_caption()
                    .text_color(c::text_subtle())
                    .child(format!("… {} more output lines", total - max_lines)),
            );
        }
        rows = rows.child(body);
    }
    rows.into_any_element()
}

pub(crate) fn render_entry(
    ix: usize,
    entry: &Entry,
    expanded: bool,
    md_style: &TextViewStyle,
    transcript: WeakEntity<Transcript>,
) -> AnyElement {
    match entry {
        Entry::Steer(text) => h_flex()
            .w_full()
            .pt_3()
            .justify_end()
            .child(
                h_flex()
                    .max_w(px(560.))
                    .gap_2()
                    .items_center()
                    .px_3()
                    .py_1p5()
                    .rounded(px(12.))
                    .rounded_tr(px(4.))
                    .border_1()
                    .border_color(c::accent().opacity(0.55))
                    .bg(c::accent().opacity(0.12))
                    .child(
                        div()
                            .px_1p5()
                            .py(px(1.))
                            .rounded(px(4.))
                            .bg(c::accent())
                            .text_caption()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c::bg())
                            .child("STEER"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_body()
                            .text_color(c::text())
                            .child(text.clone()),
                    ),
            )
            .into_any_element(),
        Entry::Artifact(card) => {
            let mut box_el = v_flex()
                .mt_3()
                .p_3()
                .gap_2()
                .radius_surface()
                .border_1()
                .border_color(c::border_strong())
                .bg(c::surface())
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .child(
                                    div()
                                        .text_label()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(c::text())
                                        .child(card.title.clone()),
                                )
                                .when_some(card.subtitle.clone(), |el, sub| {
                                    el.child(
                                        div().text_meta().text_color(c::text_subtle()).child(sub),
                                    )
                                }),
                        )
                        .when_some(card.preview_path.clone(), |el, preview_target| {
                            let tx = transcript.clone();
                            el.child(
                                div()
                                    .id(("art-preview", ix))
                                    .px_2()
                                    .py_0p5()
                                    .radius_control()
                                    .border_1()
                                    .border_color(c::accent())
                                    .bg(c::element_selected())
                                    .cursor_pointer()
                                    .text_meta()
                                    .text_color(c::accent())
                                    .on_click(move |_, _, cx| {
                                        if let Some(t) = tx.upgrade() {
                                            t.update(cx, |t, cx| {
                                                t.emit_open_preview(preview_target.clone(), cx)
                                            });
                                        }
                                    })
                                    .child("Open Preview"),
                            )
                        }),
                );

            if !card.metrics.is_empty() {
                box_el = box_el.child(h_flex().flex_wrap().gap_2().children(
                    card.metrics.iter().map(|m| {
                        let tone_color = match m.tone.as_deref() {
                            Some("good" | "success" | "green") => c::green(),
                            Some("warn" | "yellow") => c::yellow(),
                            Some("bad" | "error" | "red") => c::red(),
                            _ => c::text(),
                        };
                        v_flex()
                            .px_2p5()
                            .py_1()
                            .radius_control()
                            .border_1()
                            .border_color(c::border())
                            .bg(c::bg())
                            .child(
                                div()
                                    .text_caption()
                                    .text_color(c::text_subtle())
                                    .child(m.label.clone()),
                            )
                            .child(
                                div()
                                    .text_label()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(tone_color)
                                    .child(m.value.clone()),
                            )
                    }),
                ));
            }

            if !card.body.trim().is_empty() {
                box_el = box_el.child(
                    div()
                        .text_body()
                        .text_color(c::text_muted())
                        .child(card.body.clone()),
                );
            }

            if !card.actions.is_empty() {
                box_el = box_el.child(h_flex().flex_wrap().gap_1p5().pt_1().children(
                    card.actions.iter().enumerate().map(|(act_ix, act)| {
                        let tx = transcript.clone();
                        let act_clone = act.clone();
                        let is_primary = act.style.as_deref() == Some("primary");
                        let is_danger = act.style.as_deref() == Some("danger");
                        div()
                            .id(SharedString::from(format!("art-act-{ix}-{act_ix}")))
                            .px_2p5()
                            .py_1()
                            .radius_control()
                            .border_1()
                            .border_color(if is_primary {
                                c::accent()
                            } else if is_danger {
                                c::red()
                            } else {
                                c::border_strong()
                            })
                            .bg(if is_primary {
                                c::element_selected()
                            } else {
                                c::bg()
                            })
                            .cursor_pointer()
                            .hover(|s| s.bg(c::element_hover()))
                            .text_meta()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if is_danger { c::red() } else { c::text() })
                            .on_click(move |_, _, cx| {
                                if let Some(t) = tx.upgrade() {
                                    t.update(cx, |t, cx| {
                                        if let Some(prompt) = &act_clone.send_prompt {
                                            t.emit_send_prompt(prompt.clone(), cx);
                                        } else if let Some(url) = &act_clone.preview_url {
                                            t.emit_open_preview(url.clone(), cx);
                                        } else if let Some(path) = &act_clone.open_path {
                                            if let Some(line) = act_clone.line {
                                                t.emit_open_file_at(path.clone(), line, cx);
                                            } else {
                                                t.emit_open_file(path.clone(), cx);
                                            }
                                        }
                                    });
                                }
                            })
                            .child(act.label.clone())
                    }),
                ));
            }
            box_el.into_any_element()
        }
        Entry::User(text) => {
            let copy_text = text.to_string();
            let copy_tx = transcript.clone();
            let edit_text = text.to_string();
            let edit_tx = transcript.clone();
            let group = SharedString::from(format!("entry-{ix}"));
            v_flex()
                .group(group.clone())
                .pt_5()
                .gap_1()
                .child(
                    h_flex().w_full().justify_end().child(
                        div()
                            .max_w(px(560.))
                            .px_4()
                            .py_2p5()
                            .rounded(px(12.))
                            .rounded_tr(px(4.))
                            .border_1()
                            .border_color(c::border_strong())
                            .bg(c::elevated())
                            .text_body()
                            .text_color(c::text())
                            .child(text.clone()),
                    ),
                )
                .child(
                    h_flex()
                        .justify_end()
                        .gap_1()
                        .child(
                            div()
                                .id(("user-edit", ix))
                                .px_1p5()
                                .py_0p5()
                                .radius_control()
                                .cursor_pointer()
                                .opacity(0.)
                                .group_hover(group.clone(), |s| s.opacity(1.))
                                .text_meta()
                                .text_color(c::text_subtle())
                                .hover(|s| s.bg(c::element_hover()).text_color(c::text()))
                                .on_click(move |_, _, cx| {
                                    if let Some(t) = edit_tx.upgrade() {
                                        t.update(cx, |t, cx| {
                                            t.emit_edit_message(edit_text.clone(), cx)
                                        });
                                    }
                                })
                                .child("Edit"),
                        )
                        .child(
                            div()
                                .id(("user-copy", ix))
                                .px_1p5()
                                .py_0p5()
                                .radius_control()
                                .cursor_pointer()
                                .opacity(0.)
                                .group_hover(group, |s| s.opacity(1.))
                                .text_meta()
                                .text_color(c::text_subtle())
                                .hover(|s| s.bg(c::element_hover()).text_color(c::text()))
                                .on_click(move |_, _, cx| {
                                    if let Some(t) = copy_tx.upgrade() {
                                        t.update(cx, |t, cx| {
                                            t.copy_text(copy_text.clone(), "prompt", cx)
                                        });
                                    }
                                })
                                .child("Copy"),
                        ),
                )
                .into_any_element()
        }
        Entry::Thinking {
            label,
            body,
            duration_ms,
        } => {
            let has_body = !body.trim().is_empty();
            let in_progress = duration_ms.is_none();
            let summary = (!in_progress)
                .then(|| transcript::thinking_summary(body))
                .flatten();
            let toggle_tx = transcript.clone();
            v_flex()
                .pt_1()
                .gap_1()
                .child(
                    h_flex()
                        .id(("thinking-toggle", ix))
                        .px_1p5()
                        .py_1()
                        .gap_1p5()
                        .items_center()
                        .rounded(px(6.))
                        .text_meta()
                        .when(has_body, |d| {
                            d.cursor_pointer()
                                .hover(|s| s.bg(c::element_hover().opacity(0.5)))
                                .on_click(move |_, _, cx| {
                                    if let Some(t) = toggle_tx.upgrade() {
                                        t.update(cx, |t, cx| t.toggle_row(ix, cx));
                                    }
                                })
                        })
                        .when(in_progress, |row| {
                            row.child(spinner(("thinking-row-spin", ix), c::purple()))
                        })
                        .child(if in_progress {
                            // The label shimmers while the model is still reasoning.
                            motion::shimmer_label(label.clone(), c::purple()).into_any_element()
                        } else {
                            div()
                                .flex_none()
                                .text_color(c::text_subtle())
                                .child(label.clone())
                                .into_any_element()
                        })
                        .when_some(summary, |row, line| {
                            row.child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(c::text_muted())
                                    .child(line),
                            )
                        })
                        .when(!in_progress && has_body, |row| {
                            row.child(
                                Icon::new(if expanded {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .xsmall()
                                .flex_none()
                                .text_color(c::text_subtle()),
                            )
                        }),
                )
                .when(has_body && expanded, |d| {
                    d.child(
                        div()
                            .id(("thinking-body", ix))
                            .ml_2()
                            .max_h(px(260.))
                            .overflow_y_scroll()
                            .pl_3()
                            .pr_2p5()
                            .py_2()
                            .rounded(px(8.))
                            .border_l_2()
                            .border_color(c::purple().opacity(0.55))
                            .bg(c::surface())
                            .text_meta()
                            .text_color(c::text_muted())
                            .child(body.clone()),
                    )
                })
                .into_any_element()
        }
        Entry::Notice { text, error } => h_flex()
            .pt_3()
            .gap_1p5()
            .items_start()
            .text_meta()
            .text_color(if *error { c::red() } else { c::text_subtle() })
            .child(
                Icon::new(if *error {
                    IconName::CircleX
                } else {
                    IconName::Info
                })
                .xsmall()
                .flex_none()
                .mt(px(2.)),
            )
            // Long errors (request ids, paths) wrap inside the panel.
            .child(div().flex_1().min_w_0().child(text.clone()))
            .into_any_element(),
        Entry::Tool {
            icon,
            title,
            input,
            detail,
            state,
            elapsed_ms,
        } => {
            let target = transcript::extract_tool_target(title);
            let has_body = !input.is_empty() || !detail.is_empty();
            let show_preview = !expanded && *state == ToolState::Running && !detail.is_empty();
            let toggle_tx = transcript.clone();
            let copy_tx = transcript.clone();
            let copy_payload = if detail.is_empty() {
                input.to_string()
            } else {
                detail.to_string()
            };
            let tool_running = *state == ToolState::Running;
            let tool_failed = *state == ToolState::Failed;
            let group = SharedString::from(format!("entry-{ix}"));
            let (tool_name, tool_target) = match title.split_once("  ") {
                Some((name, target)) => (
                    SharedString::from(name.to_owned()),
                    Some(SharedString::from(target.trim().to_owned())),
                ),
                None => (title.clone(), None),
            };
            let is_edit_target = target.as_ref().is_some_and(|(_, is_edit)| *is_edit);
            let shell_kind = classify_tool_shell(
                tool_name.as_ref(),
                tool_target.as_deref(),
                is_edit_target,
                input.as_ref(),
                detail.as_ref(),
            );
            let (human_verb, human_target) =
                transcript::humanize_tool_label(tool_name.as_ref(), tool_target.as_deref());
            let is_code_edit = matches!(shell_kind, ToolShellKind::CodeEdit { .. });
            let is_terminal = matches!(shell_kind, ToolShellKind::Terminal { .. });

            // Code edits keep a structured inline diff card (EDIT badge + +/- stats + preview).
            if is_code_edit {
                let inline_diff_preview = match &shell_kind {
                    ToolShellKind::CodeEdit { diff, .. } if !expanded && !tool_running => {
                        Some(diff.clone())
                    }
                    _ => None,
                };
                let diff_stats = match &shell_kind {
                    ToolShellKind::CodeEdit { added, removed, .. }
                        if *added > 0 || *removed > 0 =>
                    {
                        Some((*added, *removed))
                    }
                    _ => None,
                };
                return div()
                    .group(group.clone())
                    .pt_2()
                    .child(
                        v_flex()
                            .rounded(px(10.))
                            .border_1()
                            .border_color(if tool_running {
                                c::accent().opacity(0.55)
                            } else {
                                c::border()
                            })
                            .overflow_hidden()
                            .child(
                                h_flex()
                                    .id(("tool-header", ix))
                                    .px_2p5()
                                    .row()
                                    .gap_1p5()
                                    .bg(c::surface())
                                    .text_meta()
                                    .when(has_body, |d| {
                                        d.cursor_pointer()
                                            .hover(|s| s.bg(c::element_hover()))
                                            .on_click(move |_, _, cx| {
                                                if let Some(t) = toggle_tx.upgrade() {
                                                    t.update(cx, |t, cx| t.toggle_row(ix, cx));
                                                }
                                            })
                                    })
                                    .when(has_body, |d| {
                                        d.child(
                                            Icon::new(if expanded {
                                                IconName::ChevronDown
                                            } else {
                                                IconName::ChevronRight
                                            })
                                            .xsmall()
                                            .text_color(c::text_subtle()),
                                        )
                                    })
                                    .child(div().size(px(6.)).rounded_full().flex_none().bg(
                                        match *state {
                                            ToolState::Running => c::accent(),
                                            ToolState::Done => c::green(),
                                            ToolState::Failed => c::red(),
                                        },
                                    ))
                                    .child(
                                        div()
                                            .px_1p5()
                                            .py(px(1.))
                                            .rounded(px(4.))
                                            .bg(c::bg())
                                            .border_1()
                                            .border_color(c::border())
                                            .font_family(MONO)
                                            .text_caption()
                                            .text_color(c::accent())
                                            .child("EDIT"),
                                    )
                                    .child(
                                        h_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap_1p5()
                                            .child(if tool_running {
                                                motion::shimmer_label(
                                                    human_verb.clone(),
                                                    c::accent(),
                                                )
                                                .into_any_element()
                                            } else {
                                                div()
                                                    .flex_none()
                                                    .text_color(c::text_muted())
                                                    .child(human_verb.clone())
                                                    .into_any_element()
                                            })
                                            .when_some(human_target, |row, tgt| {
                                                row.child(
                                                    div()
                                                        .min_w_0()
                                                        .truncate()
                                                        .font_family(MONO)
                                                        .text_color(c::text())
                                                        .child(tgt),
                                                )
                                            }),
                                    )
                                    .when_some(diff_stats, |r, (added, removed)| {
                                        r.child(
                                            h_flex()
                                                .gap_1()
                                                .font_family(MONO)
                                                .text_caption()
                                                .when(added > 0, |row| {
                                                    row.child(
                                                        div()
                                                            .px_1()
                                                            .rounded(px(4.))
                                                            .bg(c::green().opacity(0.14))
                                                            .text_color(c::green())
                                                            .child(format!("+{added}")),
                                                    )
                                                })
                                                .when(removed > 0, |row| {
                                                    row.child(
                                                        div()
                                                            .px_1()
                                                            .rounded(px(4.))
                                                            .bg(c::red().opacity(0.14))
                                                            .text_color(c::red())
                                                            .child(format!("-{removed}")),
                                                    )
                                                }),
                                        )
                                    })
                                    .when_some(target, |row, (file_path, is_edit)| {
                                        let open_tx = transcript.clone();
                                        let diff_tx = transcript.clone();
                                        row.when(is_edit, |r| {
                                            r.child(
                                                div()
                                                    .id(("tool-diff", ix))
                                                    .px_1p5()
                                                    .py_0p5()
                                                    .radius_control()
                                                    .bg(c::element())
                                                    .text_color(c::accent())
                                                    .cursor_pointer()
                                                    .hover(|s| s.bg(c::element_selected()))
                                                    .on_click(move |_, _, cx| {
                                                        cx.stop_propagation();
                                                        if let Some(t) = diff_tx.upgrade() {
                                                            t.update(cx, |t, cx| {
                                                                t.emit_open_diff(cx)
                                                            });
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
                                                .radius_control()
                                                .bg(c::element())
                                                .text_color(c::text_muted())
                                                .cursor_pointer()
                                                .hover(|s| {
                                                    s.bg(c::element_selected())
                                                        .text_color(c::text())
                                                })
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    if let Some(t) = open_tx.upgrade() {
                                                        t.update(cx, |t, cx| {
                                                            t.emit_open_file(file_path.clone(), cx);
                                                        });
                                                    }
                                                })
                                                .child("Open"),
                                        )
                                    })
                                    .when_some(*elapsed_ms, |r, ms| {
                                        r.child(
                                            div()
                                                .font_family(MONO)
                                                .text_caption()
                                                .text_color(c::text_subtle())
                                                .child(status_monitor::format_duration_ms(ms)),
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
                                            spinner(("tool-spin", ix), c::accent())
                                                .into_any_element()
                                        }
                                    }),
                            )
                            .when(tool_running, |d| {
                                d.child(motion::sweep_line(("tool-sweep", ix), c::accent()))
                            })
                            .when_some(inline_diff_preview, |d, diff| {
                                d.child(
                                    div()
                                        .bg(c::editor_dark())
                                        .border_t_1()
                                        .border_color(c::border())
                                        .child(render_code_edit_diff_shell(&diff, 6)),
                                )
                            })
                            .when(expanded && has_body, |d| {
                                let body_el: AnyElement = match &shell_kind {
                                    ToolShellKind::CodeEdit { diff, .. } => {
                                        render_code_edit_diff_shell(diff, 160)
                                    }
                                    _ => div().into_any_element(),
                                };
                                d.child(
                                    div()
                                        .id(("tool-body-scroll", ix))
                                        .max_h(px(340.))
                                        .overflow_y_scroll()
                                        .bg(c::editor_dark())
                                        .border_t_1()
                                        .border_color(c::border())
                                        .child(body_el),
                                )
                            }),
                    )
                    .into_any_element();
            }

            // Hermes-style borderless single-line execution log for reads, searches,
            // terminal commands, web fetches, skills, and MCP tools (unfolds on click).
            v_flex()
                .group(group.clone())
                .pt_1()
                .child(
                    h_flex()
                        .id(("tool-header", ix))
                        .px_1p5()
                        .py_1()
                        .gap_2()
                        .items_center()
                        .rounded(px(6.))
                        .when(expanded, |d| d.bg(c::surface().opacity(0.75)))
                        .text_meta()
                        .when(has_body, |d| {
                            d.cursor_pointer()
                                .hover(|s| s.bg(c::element_hover().opacity(0.55)))
                                .on_click(move |_, _, cx| {
                                    if let Some(t) = toggle_tx.upgrade() {
                                        t.update(cx, |t, cx| t.toggle_row(ix, cx));
                                    }
                                })
                        })
                        .child(match state {
                            ToolState::Running => {
                                spinner(("tool-spin", ix), c::accent()).into_any_element()
                            }
                            ToolState::Failed => Icon::new(IconName::CircleX)
                                .xsmall()
                                .text_color(c::red())
                                .into_any_element(),
                            ToolState::Done => Icon::new(icon.clone())
                                .xsmall()
                                .text_color(c::text_subtle())
                                .into_any_element(),
                        })
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_1p5()
                                .items_center()
                                .child(if tool_running {
                                    motion::shimmer_label(human_verb.clone(), c::accent())
                                        .font_weight(FontWeight::MEDIUM)
                                        .into_any_element()
                                } else {
                                    div()
                                        .flex_none()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(if tool_failed {
                                            c::red()
                                        } else {
                                            c::text_muted()
                                        })
                                        .child(human_verb.clone())
                                        .into_any_element()
                                })
                                .when_some(human_target, |row, tgt| {
                                    row.child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .when(is_terminal, |d| d.font_family(MONO))
                                            .text_color(c::text_subtle())
                                            .child(tgt),
                                    )
                                })
                                .when_some(*elapsed_ms, |row, ms| {
                                    row.child(
                                        div()
                                            .flex_none()
                                            .font_family(MONO)
                                            .text_caption()
                                            .text_color(c::text_subtle().opacity(0.85))
                                            .child(status_monitor::format_duration_ms(ms)),
                                    )
                                }),
                        )
                        .when_some(target, |row, (file_path, _)| {
                            let open_tx = transcript.clone();
                            row.child(
                                div()
                                    .id(("tool-open", ix))
                                    .px_1p5()
                                    .py(px(1.))
                                    .rounded(px(5.))
                                    .opacity(0.)
                                    .group_hover(group.clone(), |s| s.opacity(1.))
                                    .bg(c::element())
                                    .text_caption()
                                    .text_color(c::text_muted())
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c::element_selected()).text_color(c::text()))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        if let Some(t) = open_tx.upgrade() {
                                            t.update(cx, |t, cx| {
                                                t.emit_open_file(file_path.clone(), cx);
                                            });
                                        }
                                    })
                                    .child("Open"),
                            )
                        })
                        .when(!copy_payload.is_empty(), |r| {
                            r.child(
                                div()
                                    .id(("tool-copy", ix))
                                    .px_1p5()
                                    .py(px(1.))
                                    .rounded(px(5.))
                                    .opacity(0.)
                                    .group_hover(group.clone(), |s| s.opacity(1.))
                                    .bg(c::element())
                                    .text_caption()
                                    .text_color(c::text_subtle())
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c::element_selected()).text_color(c::text()))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        if let Some(t) = copy_tx.upgrade() {
                                            t.update(cx, |t, cx| {
                                                t.copy_text(copy_payload.clone(), "tool output", cx)
                                            });
                                        }
                                    })
                                    .child("Copy"),
                            )
                        })
                        .when(has_body, |r| {
                            r.child(
                                div()
                                    .opacity(if expanded { 1. } else { 0. })
                                    .group_hover(group, |s| s.opacity(1.))
                                    .child(
                                        Icon::new(if expanded {
                                            IconName::ChevronDown
                                        } else {
                                            IconName::ChevronRight
                                        })
                                        .xsmall()
                                        .text_color(c::text_subtle()),
                                    ),
                            )
                        }),
                )
                .when(show_preview, |d| {
                    d.child(
                        div()
                            .ml_5()
                            .mt_0p5()
                            .pl_2p5()
                            .py_1()
                            .border_l_2()
                            .border_color(c::accent().opacity(0.45))
                            .font_family(MONO)
                            .text_caption()
                            .text_color(c::text_muted())
                            .child(tail_lines(detail, 4)),
                    )
                })
                .when(expanded && has_body, |d| {
                    let body_el: AnyElement = match &shell_kind {
                        ToolShellKind::Terminal { command } => {
                            render_terminal_shell(command, detail.as_ref(), 140)
                        }
                        _ => v_flex()
                            .px_2p5()
                            .py_2()
                            .gap_1p5()
                            .font_family(MONO)
                            .text_meta()
                            .when(!input.is_empty(), |box_el| {
                                box_el.child(
                                    div()
                                        .text_color(c::accent())
                                        .child(format!("Input:\n{input}")),
                                )
                            })
                            .when(!detail.is_empty(), |box_el| {
                                box_el
                                    .child(div().text_color(c::text_muted()).child(detail.clone()))
                            })
                            .into_any_element(),
                    };
                    d.child(
                        div()
                            .id(("tool-body-scroll", ix))
                            .mt_1()
                            .ml_4()
                            .max_h(px(340.))
                            .overflow_y_scroll()
                            .rounded(px(8.))
                            .border_1()
                            .border_color(c::border())
                            .bg(c::editor_dark())
                            .child(body_el),
                    )
                })
                .into_any_element()
        }
        Entry::Assistant(md) => {
            let copy_md = md.to_string();
            let copy_md_tx = transcript.clone();
            let code_block = transcript::extract_first_code_block(md);
            let group = SharedString::from(format!("entry-{ix}"));
            v_flex()
                .group(group.clone())
                .pt_3()
                .gap_1()
                .text_body()
                .child({
                    let shown = transcript::bracket_spaced_link_targets(md)
                        .map_or_else(|| md.clone(), SharedString::from);
                    let link_tx = transcript.clone();
                    TextView::markdown(("assistant", ix), shown)
                        .style(md_style.clone())
                        // Not selectable: gpui-base only mounts its link-click
                        // listener while no selection is active, so selectable
                        // replies swallow every link click. The Copy button
                        // below still copies the whole reply.
                        .selectable(false)
                        // File links open in the editor; web links in the browser.
                        .on_link_click(move |url, _, _, cx| {
                            match transcript::local_link_target(url) {
                                Some((path, line)) => {
                                    if let Some(t) = link_tx.upgrade() {
                                        t.update(cx, |t, cx| match line {
                                            Some(line) => t.emit_open_file_at(path, line, cx),
                                            None => t.emit_open_file(path, cx),
                                        });
                                    }
                                }
                                None => cx.open_url(url),
                            }
                        })
                })
                .child(
                    h_flex()
                        .gap_1p5()
                        .opacity(0.)
                        .group_hover(group, |s| s.opacity(1.))
                        .child(
                            div()
                                .id(("asst-copy", ix))
                                .px_1p5()
                                .py_0p5()
                                .radius_control()
                                .cursor_pointer()
                                .text_meta()
                                .text_color(c::text_subtle())
                                .hover(|s| s.bg(c::element_hover()).text_color(c::text()))
                                .on_click(move |_, _, cx| {
                                    if let Some(t) = copy_md_tx.upgrade() {
                                        t.update(cx, |t, cx| {
                                            t.copy_text(copy_md.clone(), "reply", cx)
                                        });
                                    }
                                })
                                .child("Copy"),
                        )
                        .when_some(code_block, |row, (lang, code)| {
                            let code_tx = transcript.clone();
                            let label = if lang.is_empty() {
                                "Copy Code".to_owned()
                            } else {
                                format!("Copy {lang}")
                            };
                            row.child(
                                div()
                                    .id(("asst-copy-code", ix))
                                    .px_1p5()
                                    .py_0p5()
                                    .radius_control()
                                    .cursor_pointer()
                                    .text_meta()
                                    .text_color(c::accent())
                                    .hover(|s| s.bg(c::element_hover()))
                                    .on_click(move |_, _, cx| {
                                        if let Some(t) = code_tx.upgrade() {
                                            t.update(cx, |t, cx| {
                                                t.copy_text(code.clone(), "code block", cx)
                                            });
                                        }
                                    })
                                    .child(label),
                            )
                        }),
                )
                .into_any_element()
        }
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
        is_dark: palette::is_dark(),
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
    // Set shell version before any worker threads start so the backend updater
    // compares releases against this binary without mutating env concurrently.
    std::env::set_var("VELUM_APP_VERSION", env!("CARGO_PKG_VERSION"));
    // The backend relaunches this executable as its per-turn MCP tool adapter.
    if velum_code_lib::headless::tool_adapter_main() {
        return;
    }
    // Teach the highlight registry the spellings files and fences use
    // (jsx, pyi, htm, kts, ...) before the first frame renders.
    languages::register_aliases();
    let app = gpui_platform::application().with_assets(bootstrap::VelumAssets);
    app.run(|cx: &mut App| {
        gpui_component::init(cx);
        cx.bind_keys([
            KeyBinding::new("ctrl-n", NewChat, None),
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
            KeyBinding::new("f12", GoToDefinitionKey, None),
            KeyBinding::new("shift-f12", FindReferences, None),
            KeyBinding::new("f8", NextProblem, None),
            KeyBinding::new("shift-f8", PrevProblem, None),
            KeyBinding::new("ctrl-shift-space", TriggerSignatureHelp, None),
            KeyBinding::new("ctrl-shift-m", OpenProblems, None),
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
            KeyBinding::new("ctrl-shift-t", ReopenClosedTab, None),
            KeyBinding::new("ctrl-tab", NextEditorTab, None),
            KeyBinding::new("ctrl-shift-tab", PrevEditorTab, None),
            KeyBinding::new("ctrl-shift-p", OpenCommandPalette, None),
            KeyBinding::new("ctrl-shift-x", OpenExtensions, None),
            KeyBinding::new("ctrl-,", OpenSettings, None),
        ]);
        let initial_theme = palette::AppTheme::OneDark;
        palette::set_active(initial_theme);
        let config: ThemeConfig =
            serde_json::from_str(initial_theme.config_json()).expect("theme json");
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
    colab_mcp::shutdown_active_on_exit();
    #[cfg(feature = "unified-agent-runtime")]
    unified_runtime::shutdown_global();
    backend::shutdown_active();
}

/// Strips Windows extended-length verbatim path prefixes (`\\?\` / `\\?\UNC\`)
/// while preserving the path's original casing.
pub(crate) fn strip_verbatim_prefix(path: &std::path::Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{unc}"))
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else if let Some(unc) = raw.strip_prefix("//?/UNC/") {
        PathBuf::from(format!("//{unc}"))
    } else if let Some(rest) = raw.strip_prefix("//?/") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

/// Pure lexical path normalization for fast, syscall-free equality and map
/// lookups across Windows (`\\?\` stripping, `/`→`\`, ASCII case folding) and
/// Unix. Never touches the filesystem.
pub(crate) fn normalize_path_key(path: &std::path::Path) -> PathBuf {
    let stripped = strip_verbatim_prefix(path);
    let raw = stripped.to_string_lossy();
    #[cfg(windows)]
    let normalized = raw.replace('/', "\\").to_ascii_lowercase();
    #[cfg(not(windows))]
    let normalized = raw.into_owned();

    let mut out = PathBuf::new();
    for comp in std::path::Path::new(&normalized).components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !out.pop() {
                    out.push(comp.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

enum CoalescedEvent {
    Agent(String, Update),
    Interactions(String),
    RemoteChanged,
    AutomationChanged,
    TeamChanged,
    ConvoyView(Box<backend::ConvoyRunView>),
    BeadsChanged(String),
    BeadsConvoyChanged,
    BotsChanged,
}

fn convoy_view_is_output_only_delta(
    prev: &backend::ConvoyRunView,
    next: &backend::ConvoyRunView,
) -> bool {
    prev.run_id == next.run_id
        && prev.status == next.status
        && prev.active_count == next.active_count
        && prev.completed_count == next.completed_count
        && prev.failed_count == next.failed_count
        && prev.max_parallel == next.max_parallel
        && prev.escalated_count == next.escalated_count
        && prev.handed_off_count == next.handed_off_count
        && prev.workers.len() == next.workers.len()
        && prev.workers.iter().zip(&next.workers).all(|(a, b)| {
            a.agent_id == b.agent_id
                && a.status == b.status
                && a.phase == b.phase
                && a.is_silent == b.is_silent
        })
        && prev.waves.len() == next.waves.len()
        && prev.waves.iter().zip(&next.waves).all(|(wa, wb)| {
            wa.wave == wb.wave
                && wa.nodes.len() == wb.nodes.len()
                && wa.nodes.iter().zip(&wb.nodes).all(|(na, nb)| {
                    na.id == nb.id && na.status == nb.status && na.assignee == nb.assignee
                })
        })
}

enum PendingDelta {
    Assistant {
        session: String,
        text: String,
    },
    Reasoning {
        session: String,
        text: String,
    },
    Tool {
        session: String,
        task_id: String,
        text: String,
    },
}

fn flush_pending_deltas(
    pending_deltas: &mut Vec<PendingDelta>,
    immediate: &mut Vec<CoalescedEvent>,
) {
    for delta in pending_deltas.drain(..) {
        let ev = match delta {
            PendingDelta::Assistant { session, text } => {
                CoalescedEvent::Agent(session, Update::AssistantDelta(text))
            }
            PendingDelta::Reasoning { session, text } => {
                CoalescedEvent::Agent(session, Update::Reasoning(text))
            }
            PendingDelta::Tool {
                session,
                task_id,
                text,
            } => CoalescedEvent::Agent(session, Update::ToolDelta { task_id, text }),
        };
        immediate.push(ev);
    }
}

fn coalesce_event(
    event: BackendEvent,
    pending_deltas: &mut Vec<PendingDelta>,
    immediate: &mut Vec<CoalescedEvent>,
) {
    match event {
        BackendEvent::Agent(payload) => {
            let Some((session, update)) = backend::decode(&payload) else {
                return;
            };
            match update {
                Update::AssistantDelta(text) => {
                    if let Some(PendingDelta::Assistant { text: buf, .. }) =
                        pending_deltas.iter_mut().find(|d| {
                            matches!(d, PendingDelta::Assistant { session: s, .. } if s == &session)
                        })
                    {
                        buf.push_str(&text);
                    } else {
                        if pending_deltas.iter().any(|d| match d {
                            PendingDelta::Reasoning { session: s, .. }
                            | PendingDelta::Tool { session: s, .. } => s == &session,
                            PendingDelta::Assistant { .. } => false,
                        }) {
                            flush_pending_deltas(pending_deltas, immediate);
                        }
                        pending_deltas.push(PendingDelta::Assistant { session, text });
                    }
                }
                Update::Reasoning(text) => {
                    if let Some(PendingDelta::Reasoning { text: buf, .. }) =
                        pending_deltas.iter_mut().find(|d| {
                            matches!(d, PendingDelta::Reasoning { session: s, .. } if s == &session)
                        })
                    {
                        buf.push_str(&text);
                    } else {
                        if pending_deltas.iter().any(|d| match d {
                            PendingDelta::Assistant { session: s, .. }
                            | PendingDelta::Tool { session: s, .. } => s == &session,
                            PendingDelta::Reasoning { .. } => false,
                        }) {
                            flush_pending_deltas(pending_deltas, immediate);
                        }
                        pending_deltas.push(PendingDelta::Reasoning { session, text });
                    }
                }
                Update::ToolDelta { task_id, text } => {
                    if let Some(PendingDelta::Tool { text: buf, .. }) =
                        pending_deltas.iter_mut().find(|d| {
                            matches!(
                                d,
                                PendingDelta::Tool { session: s, task_id: t, .. }
                                    if s == &session && t == &task_id
                            )
                        })
                    {
                        buf.push_str(&text);
                    } else {
                        if pending_deltas.iter().any(|d| match d {
                            PendingDelta::Assistant { session: s, .. }
                            | PendingDelta::Reasoning { session: s, .. } => s == &session,
                            PendingDelta::Tool { .. } => false,
                        }) {
                            flush_pending_deltas(pending_deltas, immediate);
                        }
                        pending_deltas.push(PendingDelta::Tool {
                            session,
                            task_id,
                            text,
                        });
                    }
                }
                other => {
                    flush_pending_deltas(pending_deltas, immediate);
                    immediate.push(CoalescedEvent::Agent(session, other));
                }
            }
        }
        BackendEvent::Interactions(payload) => {
            flush_pending_deltas(pending_deltas, immediate);
            immediate.push(CoalescedEvent::Interactions(payload));
        }
        BackendEvent::RemoteChanged => {
            flush_pending_deltas(pending_deltas, immediate);
            immediate.push(CoalescedEvent::RemoteChanged);
        }
        BackendEvent::AutomationChanged => {
            flush_pending_deltas(pending_deltas, immediate);
            immediate.push(CoalescedEvent::AutomationChanged);
        }
        BackendEvent::TeamChanged => {
            flush_pending_deltas(pending_deltas, immediate);
            immediate.push(CoalescedEvent::TeamChanged);
        }
        BackendEvent::ConvoyView(view) => {
            if let Some(CoalescedEvent::ConvoyView(last)) = immediate.last_mut() {
                if last.run_id == view.run_id {
                    *last = view;
                    return;
                }
            }
            immediate.push(CoalescedEvent::ConvoyView(view));
        }
        BackendEvent::BeadsChanged(ws) => {
            flush_pending_deltas(pending_deltas, immediate);
            if let Some(CoalescedEvent::BeadsChanged(last)) = immediate.last_mut() {
                if crate::workspace::same_workspace(last, &ws) {
                    return;
                }
            }
            immediate.push(CoalescedEvent::BeadsChanged(ws));
        }
        BackendEvent::BeadsConvoyChanged => {
            flush_pending_deltas(pending_deltas, immediate);
            immediate.push(CoalescedEvent::BeadsConvoyChanged);
        }
        BackendEvent::BotsChanged => {
            flush_pending_deltas(pending_deltas, immediate);
            immediate.push(CoalescedEvent::BotsChanged);
        }
    }
}

fn drain_coalesced_events(
    events: &mut futures::channel::mpsc::UnboundedReceiver<BackendEvent>,
    limit: usize,
    pending_deltas: &mut Vec<PendingDelta>,
    immediate: &mut Vec<CoalescedEvent>,
) {
    for _ in 0..limit {
        match events.try_recv() {
            Ok(ev) => coalesce_event(ev, pending_deltas, immediate),
            Err(_) => break,
        }
    }
}
