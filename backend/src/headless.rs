//! The backend API for native shells (the GPUI desktop UI).
//!
//! Exposes the agent backend as plain Rust calls over an [`AppHandle`].
//! Agent events arrive through [`on_agent_event`] as JSON payloads.
pub use crate::AppHandle;

pub use crate::app_context::Access as WorkspaceAccess;
pub use crate::automation::{
    Assignment as AutomationAssignment, Request as AutomationRequest, View as AutomationView,
};
pub use crate::bots::{Profile as BotProfile, View as BotsView};
pub use crate::events::{AgentEvent, LimitWindow};
pub use crate::github::{
    GitHubAuthStatus, GitHubIssue, GitHubLabel, GitHubPullRequest, GitHubRepoDetails,
    GitHubUserProfile,
};
pub use crate::history::Summary;
pub use crate::interactions::{Answer, Choice, Decision, Question, Request, Snapshot};
pub use crate::kanban::{Board as KanbanBoard, Card as KanbanCard, Request as KanbanRequest};
pub use crate::memory::{Note as MemoryNote, Request as MemoryRequest, View as MemoryView};
pub use crate::message_queue::{
    Message as QueueMessage, Request as QueueRequest, Snapshot as QueueSnapshot,
};
pub use crate::plugin_catalog::View as PluginCatalogView;
pub use crate::plugins::{
    Command as PluginCommand, Installed as PluginInstalled, Manifest as PluginManifest,
    Preview as PluginPreview,
};
pub use crate::provider_auth::{
    ClaudeAuthStatus, CodexAuthStatus, ProviderAccountStatus, Snapshot as AuthSnapshot,
};
pub use crate::provider_models::{Catalog, Model, RunOptions};
pub use crate::provider_usage::ProviderQuota;
pub use crate::providers::Provider;
pub use crate::remote::{Invitation as RemoteInvitation, Status as RemoteStatus};
pub use crate::runner::NewInfo;
pub use crate::skill_catalog::View as SkillCatalogView;
pub use crate::skill_github::GitHubRepoResult as SkillGitHubRepo;
pub use crate::skills::{
    Installed as SkillInstalled, LocalDraft as SkillLocalDraft, Preview as SkillPreview,
};
pub use crate::subq::KeyStatus as SubqKeyStatus;
pub use crate::team::{Message as TeamMessage, Request as TeamRequest, View as TeamView};
pub use crate::tool_bridge::{
    register_colab_handler, ColabHandler, Permissions as ToolBridgePermissions,
};
pub use crate::usb::Device as UsbDevice;

/// Serves the per-turn MCP tool adapter when this process was launched as
/// one (`--velum-tool-stdio`) and returns true. Native shells must call this
/// first in `main`: the backend launches its own executable as the adapter,
/// so without it every turn would open another shell window.
pub fn tool_adapter_main() -> bool {
    if std::env::args().any(|arg| arg == "--velum-desktop-agent") {
        #[cfg(windows)]
        crate::desktop_agent::stdio();
        return true;
    }
    if !std::env::args().any(|arg| arg == "--velum-tool-stdio") {
        return false;
    }
    if let Err(error) = crate::tool_bridge::stdio() {
        eprintln!("{error}");
        std::process::exit(1);
    }
    true
}

/// Builds the backend and hands its handle to `on_ready`, then parks the
/// calling thread for the life of the process (the backend's own threads
/// do the work; process exit is the teardown). Call it from a background
/// thread: the native shell keeps the main thread for its own event loop.
pub fn run(on_ready: impl FnOnce(AppHandle) + Send + 'static) {
    let app = crate::build_backend().expect("error while building backend");
    on_ready(app);
    loop {
        std::thread::park();
    }
}

/// Calls `f` with the JSON payload of every `agent-event`:
/// `{"id": session, "seq": n, "event": {"kind": ..., ...}}`.
pub fn on_agent_event(app: &AppHandle, f: impl Fn(&str) + Send + Sync + 'static) {
    app.listen_any("agent-event", move |event| f(event.payload()));
}

/// Calls `f` with the JSON payload of every `agent-interactions`:
/// `{"id": session, "snapshot": {"generation", "revision", "active", "requests": [...]}}`.
pub fn on_agent_interactions(app: &AppHandle, f: impl Fn(&str) + Send + Sync + 'static) {
    app.listen_any("agent-interactions", move |event| f(event.payload()));
}

/// Calls `f` whenever remote companion status changes (`remote-status` event).
pub fn on_remote_status(app: &AppHandle, f: impl Fn() + Send + Sync + 'static) {
    app.listen_any("remote-status", move |_| f());
}

/// Calls `f` whenever automation jobs or runs change (`automation-changed` event).
pub fn on_automation_changed(app: &AppHandle, f: impl Fn() + Send + Sync + 'static) {
    app.listen_any("automation-changed", move |_| f());
}

/// Calls `f` whenever a Team Room message is posted or cleared (`team-changed` event).
pub fn on_team_changed(app: &AppHandle, f: impl Fn() + Send + Sync + 'static) {
    app.listen_any("team-changed", move |_| f());
}

/// Calls `f` whenever an Autonomous Beads Convoy run or worker updates (`beads-convoy-changed`).
pub fn on_beads_convoy_view(app: &AppHandle, f: impl Fn(ConvoyRunView) + Send + Sync + 'static) {
    app.listen_any("beads-convoy-changed", move |event| {
        if let Ok(view) = serde_json::from_str(event.payload()) {
            f(view)
        }
    });
}

pub fn on_beads_convoy_changed(app: &AppHandle, f: impl Fn() + Send + Sync + 'static) {
    app.listen_any("beads-convoy-changed", move |_| f());
}

/// Calls `f` whenever Mandatory Beads policy or compliance counters change (`beads-policy-changed`).
pub fn on_beads_policy_changed(app: &AppHandle, f: impl Fn() + Send + Sync + 'static) {
    app.listen_any("beads-policy-changed", move |_| f());
}

/// Calls `f` with the normalized workspace path whenever `.beads/` data mutates (`beads-changed`).
pub fn on_beads_changed(app: &AppHandle, f: impl Fn(String) + Send + Sync + 'static) {
    app.listen_any("beads-changed", move |event| {
        let ws = serde_json::from_str::<String>(event.payload())
            .unwrap_or_else(|_| event.payload().to_owned());
        f(ws);
    });
}

/// Calls `f` whenever bot profiles are saved or deleted (`bots-changed` event).
pub fn on_bots_changed(app: &AppHandle, f: impl Fn() + Send + Sync + 'static) {
    app.listen_any("bots-changed", move |_| f());
}

/// Registers a session; see `agent_new` for the WebView equivalent.
/// `tab` is the durable conversation id history is keyed by; it defaults to
/// `id` for conversations that only exist in this shell.
pub fn new_session(
    app: &AppHandle,
    id: &str,
    tab: Option<&str>,
    workspace: Option<String>,
    provider: Provider,
    options: RunOptions,
    bot: Option<&str>,
) -> Result<NewInfo, String> {
    crate::runner::agent_new(
        app.clone(),
        id.to_owned(),
        workspace,
        tab.map(str::to_owned),
        Some(provider),
        Some(options),
        Some(false),
        bot.map(str::to_owned),
        None,
        None,
    )
}

/// Registers a session that continues a saved conversation under `tab`.
pub fn resume_session(
    app: &AppHandle,
    id: &str,
    tab: &str,
    workspace: String,
    provider: Provider,
    options: RunOptions,
) -> Result<NewInfo, String> {
    crate::runner::agent_new(
        app.clone(),
        id.to_owned(),
        Some(workspace),
        Some(tab.to_owned()),
        Some(provider),
        Some(options),
        Some(true),
        None,
        None,
        None,
    )
}

/// Changes the model or reasoning level of an idle conversation.
pub fn configure(app: &AppHandle, tab: &str, options: RunOptions) -> Result<(), String> {
    crate::runner::agent_configure(app.clone(), app.state(), tab.to_owned(), options)
}

/// The installed provider's model catalog. Blocking: call from a worker.
pub fn models(provider: Provider) -> Catalog {
    crate::provider_models::catalog(provider, false)
}

/// Forces a fresh model catalog discovery, bypassing the in-memory cache. Blocking: call from a worker.
pub fn models_refresh(provider: Provider) -> Catalog {
    crate::provider_models::catalog(provider, true)
}

/// Account-level remaining usage & rate-limit windows for a provider. Blocking: call from a worker.
pub fn provider_quota(provider: Provider, refresh: bool) -> ProviderQuota {
    crate::provider_usage::provider_quota(provider, refresh)
}

/// Pre-warms a provider CLI and populates the model catalog cache. Blocking: call from a worker.
pub fn warmup(provider: Provider) -> Catalog {
    let _ = crate::provider_models::warmup(provider);
    crate::provider_models::catalog(provider, false)
}

/// One provider's identity and CLI presence, for a provider picker.
pub struct ProviderInfo {
    pub id: Provider,
    /// Whether the provider's CLI resolves on this machine.
    pub installed: bool,
}

/// Every provider with its CLI presence, in picker order.
pub fn providers() -> Vec<ProviderInfo> {
    Provider::ALL
        .into_iter()
        .map(|id| ProviderInfo {
            id,
            installed: id.resolve().is_some(),
        })
        .collect()
}

/// Saved conversations, most recent first.
pub fn history(app: &AppHandle, limit: usize) -> Vec<Summary> {
    app.state::<crate::history::HistoryState>().summaries(limit)
}

/// Permanently removes a saved conversation from history.
pub fn history_forget(app: &AppHandle, tab_id: &str) -> Result<(), String> {
    app.state::<crate::history::HistoryState>().forget(tab_id)
}

/// Pending approvals/questions for a conversation.
pub fn interactions(app: &AppHandle, id: &str) -> Result<Snapshot, String> {
    crate::runner::interactions_snapshot(app, id)
}

/// Answers one approval or question.
pub fn respond(app: &AppHandle, id: &str, decision: Decision) -> Result<Snapshot, String> {
    crate::runner::respond_interaction(app, id, decision, "desktop")
}

/// Starts (or queues) a turn. `yolo` skips per-tool approval prompts.
pub fn send(app: &AppHandle, id: &str, prompt: &str, yolo: bool) -> Result<(), String> {
    crate::runner::agent_send(
        app.clone(),
        app.state(),
        id.to_owned(),
        prompt.to_owned(),
        yolo,
        None,
    )
    .map(|_| ())
}

pub fn stop(app: &AppHandle, id: &str) -> Result<(), String> {
    crate::runner::agent_stop(app.clone(), app.state(), id.to_owned())
}

/// Drop an unused session when a provider handoff fails before its first turn.
pub fn discard_new_session(app: &AppHandle, id: &str) -> Result<(), String> {
    crate::runner::agent_destroy(app.clone(), app.state(), id.to_owned())
}

/// Runs backend teardown (flushes history, stops remote tunnels, cleans up
/// provider processes and notifications) without calling `std::process::exit`.
pub fn shutdown(app: &AppHandle) {
    crate::shutdown(app);
}

/// Admits an application update only when no conversations or queues are active.
pub fn begin_update(app: &AppHandle) -> Result<(), String> {
    app.state::<crate::runner::AgentState>().begin_update()
}

/// Clears the update lock if downloading or launching the installer fails.
pub fn cancel_update(app: &AppHandle) {
    app.state::<crate::runner::AgentState>().cancel_update();
}

/// Flushes buffered conversation history synchronously before restarting.
pub fn flush_history(app: &AppHandle) -> Result<(), String> {
    crate::history::flush_before_update(app)
}

/// Ends the app, running backend shutdown and exiting.
pub fn exit(app: &AppHandle) {
    app.exit(0);
}

/// Runs one kanban board request for a workspace, mirroring `kanban_request`.
/// Blocking file IO: call from a worker thread.
pub fn kanban(
    app: &AppHandle,
    workspace: &str,
    request: KanbanRequest,
) -> Result<KanbanBoard, String> {
    if let KanbanRequest::Save { card, .. } = &request {
        if let Some(a) = &card.assignment {
            app.state::<crate::bots::Store>().get(&a.bot_id)?;
        }
    }
    let board = app
        .state::<crate::kanban::Store>()
        .request(workspace, request)?;
    crate::automation::sync(app, workspace, &board)
        .map_err(|e| format!("Board saved, but its schedule could not be updated: {e}"))?;
    Ok(board)
}

/// Creates a backlog card with a fresh id, using the board's live revision.
pub fn kanban_create(app: &AppHandle, workspace: &str, title: &str) -> Result<KanbanBoard, String> {
    let board = kanban(app, workspace, KanbanRequest::Load {})?;
    let card = KanbanCard {
        id: uuid::Uuid::new_v4().to_string(),
        title: title.to_owned(),
        column: "backlog".into(),
        priority: "normal".into(),
        ..Default::default()
    };
    kanban(
        app,
        workspace,
        KanbanRequest::Save {
            revision: board.revision,
            card: Box::new(card),
        },
    )
}

/// Creates a scheduled Kanban card with an automation assignment and syncs the scheduler.
pub fn kanban_create_scheduled(
    app: &AppHandle,
    workspace: &str,
    title: &str,
    description: &str,
    assignment: AutomationAssignment,
) -> Result<KanbanBoard, String> {
    let board = kanban(app, workspace, KanbanRequest::Load {})?;
    let card = KanbanCard {
        id: uuid::Uuid::new_v4().to_string(),
        title: title.to_owned(),
        description: description.to_owned(),
        column: "backlog".into(),
        priority: "normal".into(),
        assignment: Some(assignment),
        ..Default::default()
    };
    kanban(
        app,
        workspace,
        KanbanRequest::Save {
            revision: board.revision,
            card: Box::new(card),
        },
    )
}

/// Executes an automation scheduler request (list, configure, pause, run, stop, set_automatic).
pub fn automation_view(
    app: &AppHandle,
    request: AutomationRequest,
) -> Result<AutomationView, String> {
    let val = crate::automation::request(app, request)?;
    serde_json::from_value::<AutomationView>(val).map_err(|e| e.to_string())
}

/// Validates a cron expression + IANA timezone and returns the next 3 upcoming Unix timestamps.
pub fn automation_preview(app: &AppHandle, cron: &str, timezone: &str) -> Result<Vec<u64>, String> {
    let val = crate::automation::request(
        app,
        AutomationRequest::Preview {
            cron: cron.to_owned(),
            timezone: timezone.to_owned(),
        },
    )?;
    let times = val["times"]
        .as_array()
        .ok_or("Unexpected cron preview response.")?
        .iter()
        .filter_map(serde_json::Value::as_u64)
        .collect();
    Ok(times)
}

/// Executes a Team Room request (list, post, clear) and broadcasts
/// `team-changed` after mutations. Blocking file IO: call from a worker.
pub fn team_view(app: &AppHandle, request: TeamRequest) -> Result<TeamView, String> {
    let mutated = !matches!(request, TeamRequest::List { .. });
    // A user post that @mentions bots wakes each of them for a room reply.
    let wake = match &request {
        TeamRequest::Post {
            workspace,
            author_id,
            text,
            mentions,
            ..
        } if author_id == "user" && !mentions.is_empty() => {
            Some((workspace.clone(), mentions.clone(), text.clone()))
        }
        _ => None,
    };
    let view = app.state::<crate::team::Store>().request(request)?;
    if mutated {
        crate::team::changed(app);
    }
    if let Some((workspace, mentions, text)) = wake {
        crate::team::wake_mentions(app, &workspace, &mentions, &text);
        // Re-list so the caller sees "replying" state and any system notes.
        return app
            .state::<crate::team::Store>()
            .request(TeamRequest::List { workspace });
    }
    Ok(view)
}

/// Generates a valid UUID v4 identifier for a new bot profile.
pub fn new_bot_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Every bot profile with the vault root and load warnings.
pub fn bots(app: &AppHandle) -> Result<BotsView, String> {
    app.state::<crate::bots::Store>()
        .request(crate::bots::Request::List {})
}

/// Creates or updates a bot profile and broadcasts `bots-changed`.
pub fn bots_save(app: &AppHandle, profile: BotProfile) -> Result<BotsView, String> {
    let view = app
        .state::<crate::bots::Store>()
        .request(crate::bots::Request::Save {
            profile: Box::new(profile),
        })?;
    crate::bots::changed(app);
    Ok(view)
}

/// Restores a previously removed bot registration.
pub fn bots_restore(app: &AppHandle, id: &str) -> Result<BotsView, String> {
    let view = app
        .state::<crate::bots::Store>()
        .request(crate::bots::Request::Restore { id: id.to_owned() })?;
    crate::bots::changed(app);
    Ok(view)
}

/// Removes a bot registration (keeping its Markdown/memory files on disk).
pub fn bots_delete(app: &AppHandle, id: &str, revision: &str) -> Result<BotsView, String> {
    let view = app
        .state::<crate::bots::Store>()
        .request(crate::bots::Request::Delete {
            id: id.to_owned(),
            revision: revision.to_owned(),
        })?;
    crate::bots::changed(app);
    // Pause this bot's scheduled jobs immediately so orphaned schedules
    // surface in Automations instead of failing one tick at a time.
    crate::automation::pause_jobs_for_bot(app, id);
    if let Some(routines) = app.try_state::<crate::routines::RoutinesState>() {
        routines.pause_for_bot(id);
    }
    Ok(view)
}

/// Runs a memory request against one bot's private vault for `workspace`.
pub fn bots_memory(
    app: &AppHandle,
    id: &str,
    workspace: &str,
    request: MemoryRequest,
) -> Result<MemoryView, String> {
    let resolved = crate::runner::resolve_workspace(Some(workspace.to_owned()))?;
    let writing = !matches!(&request, crate::memory::Request::List { .. });
    let view = app
        .state::<crate::bots::Store>()
        .memory(id)?
        .request(&resolved.display().to_string(), request)?;
    if writing {
        crate::memory::changed(app);
    }
    Ok(view)
}

/// Renders the exact `<velum-bot>` identity block that will be injected for a profile.
pub fn bots_context(app: &AppHandle, profile: &BotProfile) -> Result<String, String> {
    app.state::<crate::bots::Store>().context(profile)
}

/// Returns `(soul.md, agent.md)` paths on disk so the IDE can open them in tabs.
pub fn bots_files(
    app: &AppHandle,
    id: &str,
) -> Result<(std::path::PathBuf, std::path::PathBuf), String> {
    app.state::<crate::bots::Store>().profile_files(id)
}

/// Validates a bot's 5-field cron schedule + IANA timezone and returns the next due Unix timestamp.
pub fn bots_next_due(cron: &str, timezone: &str) -> Result<u64, String> {
    crate::automation::next_due(cron, timezone, crate::automation::now())
}

/// Opens a bot's profile files (or its memory vault) in the file manager.
pub fn bots_open(app: &AppHandle, id: &str, memory: bool) -> Result<(), String> {
    crate::bots::bots_open(app.clone(), id.to_owned(), Some(memory))
}

/// Runs one memory-vault request for a workspace, mirroring `memory_request`.
/// Blocking file IO: call from a worker thread.
pub fn memory(
    app: &AppHandle,
    workspace: &str,
    request: MemoryRequest,
) -> Result<MemoryView, String> {
    crate::memory::memory_request(app.clone(), workspace.to_owned(), request)
}

/// Opens the shared memory vault in the file manager.
pub fn memory_open(app: &AppHandle) -> Result<(), String> {
    crate::memory::memory_open(app.clone())
}

/// Opens a path with the system handler (folder in Explorer, URL in browser).
pub fn open_path(_app: &AppHandle, path: &str) -> Result<(), String> {
    crate::opener::open_path(path)
}

/// Program, arguments and label for an interactive user shell (`auto`,
/// `pwsh`, `powershell` or `cmd`), with editor-style PowerShell syntax colors
/// when `syntax_colors` is set. The user's profile still loads.
pub fn user_shell(shell: &str, syntax_colors: bool) -> (String, Vec<String>, String) {
    let (program, args, label) = crate::pty::resolve_shell(shell);
    let args = crate::pty::shell_args(args, &program, syntax_colors);
    (program, args, label)
}

/// The existing path a terminal reference names, resolved against `base`.
pub fn resolve_terminal_path(
    base: Option<&std::path::Path>,
    raw: &str,
) -> Option<std::path::PathBuf> {
    crate::terminal_links::resolve_path(base, raw)
}

/// Opens a file at `line:column` in Zed, VS Code or Cursor (else the system
/// handler). Returns the name of what opened it.
pub fn open_terminal_path(
    app: &AppHandle,
    path: &std::path::Path,
    line: Option<u32>,
    column: Option<u32>,
) -> Result<String, String> {
    crate::terminal_links::open_location(app, path, line, column)
}

/// The saved UI preferences profile (`appearance.json`), if any.
pub fn preferences(app: &AppHandle) -> Result<Option<serde_json::Value>, String> {
    app.state::<crate::preferences::PreferenceStore>().load()
}

/// Stores native-shell settings under `settings.gpui` in the shared UI
/// preferences profile, preserving every other key the WebView app saved.
pub fn save_shell_preferences(app: &AppHandle, gpui: serde_json::Value) -> Result<(), String> {
    let store = app.state::<crate::preferences::PreferenceStore>();
    store.update(|profile| {
        let Some(settings) = profile
            .get_mut("settings")
            .and_then(serde_json::Value::as_object_mut)
        else {
            return Err("Saved settings profile is malformed.".into());
        };
        settings.insert("gpui".into(), gpui);
        Ok(())
    })
}

/// Lists installed Velum command plugins (`velum-plugin.json`).
pub fn plugins_list(app: &AppHandle) -> Vec<PluginInstalled> {
    crate::plugins::plugins_list(app.state())
}

/// Fetches and validates a GitHub Velum plugin (`owner/repo`) for review before install.
pub fn plugins_preview(
    app: &AppHandle,
    repository: &str,
    commit: Option<&str>,
) -> Result<PluginPreview, String> {
    app.state::<crate::plugins::PluginState>()
        .preview_sync(repository, commit)
}

/// Installs a previously reviewed GitHub Velum plugin by its digest.
pub fn plugins_install(
    app: &AppHandle,
    repository: &str,
    reviewed_digest: &str,
) -> Result<(), String> {
    app.state::<crate::plugins::PluginState>()
        .install(repository, reviewed_digest)
}

/// Enables or disables an installed Velum plugin.
pub fn plugins_enable(app: &AppHandle, id: &str, enabled: bool) -> Result<(), String> {
    crate::plugins::plugins_enable(app.state(), id.to_owned(), enabled)
}

/// Aggregated authentication status across providers and GitHub for Settings.
#[derive(Clone, Debug, Default)]
pub struct ProviderAuthOverview {
    pub claude: Option<ClaudeAuthStatus>,
    pub antigravity_signed_in: bool,
    pub codex: CodexAuthStatus,
    pub muse: ProviderAccountStatus,
    pub opencode: ProviderAccountStatus,
    pub mimo: ProviderAccountStatus,
    pub subq: SubqKeyStatus,
    pub github: GitHubAuthStatus,
}

/// Scans provider & GitHub authentication state. Blocking: call from a worker thread.
pub fn provider_auth_overview(app: &AppHandle) -> ProviderAuthOverview {
    let claude = crate::provider_auth::claude_auth_status_sync().ok();
    let antigravity_signed_in = crate::provider_auth::antigravity_is_authenticated_sync();
    let codex = crate::provider_auth::codex_auth_status_sync();
    let muse = crate::provider_auth::muse_auth_status_sync();
    let opencode = crate::provider_auth::opencode_auth_status_sync();
    let mimo = crate::provider_auth::mimo_auth_status_sync();
    let subq = crate::subq::key_status();
    let github = crate::github::auth_status_sync(&app.state::<crate::github::GitHubState>());
    ProviderAuthOverview {
        claude,
        antigravity_signed_in,
        codex,
        muse,
        opencode,
        mimo,
        subq,
        github,
    }
}

pub fn new_auth_session_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

pub fn claude_auth_status() -> Result<ClaudeAuthStatus, String> {
    crate::provider_auth::claude_auth_status_sync()
}

pub fn claude_auth_logout() -> Result<ClaudeAuthStatus, String> {
    crate::provider_auth::claude_auth_logout_sync()
}

pub fn claude_login_start(app: &AppHandle, id: &str, mode: Option<&str>) -> Result<(), String> {
    crate::provider_auth::claude_login_start(
        app.clone(),
        app.state(),
        id.to_owned(),
        mode.map(str::to_owned),
    )
}

pub fn claude_login_status(app: &AppHandle, id: &str) -> Result<AuthSnapshot, String> {
    crate::provider_auth::claude_login_status(app.state(), id.to_owned())
}

pub fn claude_login_cancel(app: &AppHandle, id: &str) {
    crate::provider_auth::claude_login_cancel(app.state(), id.to_owned());
}

pub fn antigravity_login_start(app: &AppHandle, id: &str) -> Result<(), String> {
    crate::provider_auth::antigravity_login_start(app.clone(), app.state(), id.to_owned())
}

pub fn antigravity_login_status(app: &AppHandle, id: &str) -> Result<AuthSnapshot, String> {
    crate::provider_auth::antigravity_login_status(app.state(), id.to_owned())
}

pub fn antigravity_login_submit(app: &AppHandle, id: &str, code: &str) -> Result<(), String> {
    crate::provider_auth::antigravity_login_submit(app.state(), id.to_owned(), code.to_owned())
}

pub fn antigravity_login_cancel(app: &AppHandle, id: &str) {
    crate::provider_auth::antigravity_login_cancel(app.state(), id.to_owned());
}

pub fn codex_login_start(app: &AppHandle, id: &str, mode: Option<&str>) -> Result<(), String> {
    crate::provider_auth::codex_login_start(app, app.state(), id.to_owned(), mode)
}

pub fn codex_auth_logout() -> Result<CodexAuthStatus, String> {
    crate::provider_auth::codex_auth_logout_sync()
}

pub fn muse_login_start(app: &AppHandle, id: &str) -> Result<(), String> {
    crate::provider_auth::muse_login_start(app, app.state(), id.to_owned())
}

pub fn muse_auth_logout() -> Result<ProviderAccountStatus, String> {
    crate::provider_auth::muse_auth_logout_sync()
}

pub fn mimo_login_start(app: &AppHandle, id: &str) -> Result<(), String> {
    crate::provider_auth::mimo_login_start(app, app.state(), id.to_owned())
}

pub fn mimo_auth_logout() -> Result<ProviderAccountStatus, String> {
    crate::provider_auth::mimo_auth_logout_sync()
}

pub fn github_oauth_start(app: &AppHandle, id: &str) -> Result<(), String> {
    crate::provider_auth::github_oauth_start(app, app.state(), id.to_owned())
}

pub fn github_cli_logout() -> Result<(), String> {
    crate::github::cli_logout_sync()
}

pub fn oauth_login_status(app: &AppHandle, id: &str) -> Result<AuthSnapshot, String> {
    crate::provider_auth::oauth_login_status(app.state(), id.to_owned())
}

pub fn oauth_login_cancel(app: &AppHandle, id: &str) {
    crate::provider_auth::oauth_login_cancel(app.state(), id.to_owned());
}

pub fn subq_key_status() -> SubqKeyStatus {
    crate::subq::key_status()
}

pub fn subq_key_save(app: &AppHandle, key: &str) -> Result<SubqKeyStatus, String> {
    crate::subq::save_key_sync(&app.state::<crate::subq::SubqStore>(), key)
}

pub fn subq_key_clear(app: &AppHandle) -> Result<SubqKeyStatus, String> {
    crate::subq::clear_key_sync(&app.state::<crate::subq::SubqStore>())
}

pub fn github_auth_status(app: &AppHandle) -> GitHubAuthStatus {
    crate::github::auth_status_sync(&app.state::<crate::github::GitHubState>())
}

pub fn github_save_pat(app: &AppHandle, token: &str) -> Result<GitHubUserProfile, String> {
    crate::github::save_pat_sync(&app.state::<crate::github::GitHubState>(), token)
}

pub fn github_clear_pat(app: &AppHandle) -> Result<(), String> {
    crate::github::clear_pat_sync(&app.state::<crate::github::GitHubState>())
}

pub fn github_user_profile(app: &AppHandle) -> Result<GitHubUserProfile, String> {
    crate::github::user_profile_sync(&app.state::<crate::github::GitHubState>())
}

pub fn github_repo_details(
    app: &AppHandle,
    workspace: &str,
    repo: Option<&str>,
) -> Result<GitHubRepoDetails, String> {
    crate::github::repo_details_sync(&app.state::<crate::github::GitHubState>(), workspace, repo)
}

pub fn github_repo_pulls(
    app: &AppHandle,
    workspace: &str,
    repo: Option<&str>,
    state_filter: Option<&str>,
) -> Result<Vec<GitHubPullRequest>, String> {
    crate::github::repo_pulls_sync(
        &app.state::<crate::github::GitHubState>(),
        workspace,
        repo,
        state_filter,
    )
}

pub fn github_repo_issues(
    app: &AppHandle,
    workspace: &str,
    repo: Option<&str>,
    state_filter: Option<&str>,
) -> Result<Vec<GitHubIssue>, String> {
    crate::github::repo_issues_sync(
        &app.state::<crate::github::GitHubState>(),
        workspace,
        repo,
        state_filter,
    )
}

pub fn github_create_issue(
    app: &AppHandle,
    workspace: &str,
    repo: Option<&str>,
    title: &str,
    body: &str,
) -> Result<GitHubIssue, String> {
    crate::github::create_issue_sync(
        &app.state::<crate::github::GitHubState>(),
        workspace,
        repo,
        title,
        body,
    )
}

pub fn github_pr_diff(
    app: &AppHandle,
    workspace: &str,
    repo: Option<&str>,
    number: u64,
) -> Result<String, String> {
    crate::github::fetch_pr_diff_sync(
        &app.state::<crate::github::GitHubState>(),
        workspace,
        repo,
        number,
    )
}

pub fn github_post_pr_review(
    app: &AppHandle,
    workspace: &str,
    repo: Option<&str>,
    number: u64,
    event: &str,
    body: &str,
) -> Result<String, String> {
    crate::github::post_pr_review_sync(
        &app.state::<crate::github::GitHubState>(),
        workspace,
        repo,
        number,
        event,
        body,
    )
}

pub use crate::worktrees::GitWorktree;

pub fn git_list_worktrees(workspace: &str) -> Result<Vec<GitWorktree>, String> {
    crate::worktrees::list_worktrees(std::path::Path::new(workspace))
}

pub fn git_add_worktree(
    workspace: &str,
    target_path: &str,
    branch: &str,
    base_ref: Option<&str>,
    create_branch: bool,
) -> Result<GitWorktree, String> {
    crate::worktrees::add_worktree(
        std::path::Path::new(workspace),
        std::path::Path::new(target_path),
        branch,
        base_ref,
        create_branch,
    )
}

pub fn git_remove_worktree(workspace: &str, target_path: &str, force: bool) -> Result<(), String> {
    crate::worktrees::remove_worktree(
        std::path::Path::new(workspace),
        std::path::Path::new(target_path),
        force,
    )
}

pub fn git_prune_worktrees(workspace: &str) -> Result<String, String> {
    crate::worktrees::prune_worktrees(std::path::Path::new(workspace))
}

pub fn git_suggest_worktree_path(workspace: &str, branch: &str) -> String {
    crate::worktrees::suggest_worktree_path(std::path::Path::new(workspace), branch)
        .to_string_lossy()
        .into_owned()
}

/// Uninstalls a Velum plugin by id.
pub fn plugins_remove(app: &AppHandle, id: &str) -> Result<(), String> {
    crate::plugins::plugins_remove(app.state(), id.to_owned())
}

/// Curated Velum plugin directory. Blocking: call from a worker thread.
pub fn plugins_catalog(app: &AppHandle, refresh: bool) -> PluginCatalogView {
    app.state::<crate::plugin_catalog::Store>()
        .get_sync(refresh)
}

/// Lists installed Velum skills (`velum-skill.json`).
pub fn skills_list(app: &AppHandle) -> Vec<SkillInstalled> {
    crate::skills::skills_list(app.state())
}

/// Curated Velum skill directory. Blocking: call from a worker thread.
pub fn skills_catalog(app: &AppHandle, refresh: bool) -> SkillCatalogView {
    app.state::<crate::skill_catalog::Store>().get_sync(refresh)
}

/// Searches GitHub repositories for Velum skills. Blocking: call from a worker thread.
pub fn skills_search_github(query: &str) -> Result<Vec<SkillGitHubRepo>, String> {
    crate::skill_github::search(query)
}

/// Fetches and validates a GitHub Velum skill (`owner/repo`) for review before install.
pub fn skills_preview(
    app: &AppHandle,
    repository: &str,
    commit: Option<&str>,
) -> Result<SkillPreview, String> {
    app.state::<crate::skills::SkillState>()
        .preview_sync(repository, commit)
}

/// Installs a previously reviewed GitHub Velum skill by its digest.
pub fn skills_install(
    app: &AppHandle,
    repository: &str,
    reviewed_digest: &str,
) -> Result<(), String> {
    app.state::<crate::skills::SkillState>()
        .install(repository, reviewed_digest)
}

/// Enables or disables an installed Velum skill.
pub fn skills_enable(app: &AppHandle, id: &str, enabled: bool) -> Result<(), String> {
    crate::skills::skills_enable(app.state(), id.to_owned(), enabled)
}

/// Removes an installed Velum skill.
pub fn skills_remove(app: &AppHandle, id: &str) -> Result<(), String> {
    crate::skills::skills_remove(app.state(), id.to_owned())
}

/// Saves or updates a local Velum skill on disk.
pub fn skills_save_local(
    app: &AppHandle,
    draft: SkillLocalDraft,
) -> Result<SkillInstalled, String> {
    crate::skills::skills_save_local(app.state(), draft)
}

/// Replaces the active skill selection on a conversation tab (applied on next turn).
pub fn configure_skills(
    app: &AppHandle,
    tab_id: &str,
    skill_ids: Vec<String>,
) -> Result<Vec<String>, String> {
    crate::runner::agent_configure_skills(app.clone(), app.state(), tab_id.to_owned(), skill_ids)
}

/// Snapshot of LAN, Tailscale, Tunnel, USB, paired devices & pending approvals.
pub fn remote_status(app: &AppHandle) -> RemoteStatus {
    crate::remote::remote_status(app.state())
}

pub fn remote_lan_check(app: &AppHandle) -> RemoteStatus {
    crate::remote::remote_lan_check(app.clone())
}

pub fn remote_lan_enable(app: &AppHandle, enabled: bool) -> Result<RemoteStatus, String> {
    crate::async_runtime::block_on(crate::remote::remote_lan_enable(app.clone(), enabled))
}

pub fn remote_lan_pair(app: &AppHandle) -> Result<RemoteInvitation, String> {
    crate::remote::remote_lan_pair(app.clone())
}

pub fn remote_lan_connect(app: &AppHandle) -> Result<(RemoteStatus, RemoteInvitation), String> {
    crate::async_runtime::block_on(crate::remote::remote_lan_connect(app.clone()))
}

pub fn remote_check_tailscale(app: &AppHandle) -> RemoteStatus {
    crate::async_runtime::block_on(crate::remote::remote_check_tailscale(app.clone()))
}

pub fn remote_enable(app: &AppHandle, enabled: bool) -> Result<RemoteStatus, String> {
    crate::async_runtime::block_on(crate::remote::remote_enable(app.clone(), enabled))
}

pub fn remote_pair(app: &AppHandle) -> Result<RemoteInvitation, String> {
    crate::remote::remote_pair(app.clone())
}

pub fn remote_tailscale_connect(
    app: &AppHandle,
) -> Result<(RemoteStatus, RemoteInvitation), String> {
    crate::async_runtime::block_on(crate::remote::remote_tailscale_connect(app.clone()))
}

pub fn remote_tunnel_enable(app: &AppHandle, enabled: bool) -> Result<RemoteStatus, String> {
    crate::async_runtime::block_on(crate::remote::remote_tunnel_enable(app.clone(), enabled))
}

pub fn remote_tunnel_pair(app: &AppHandle) -> Result<RemoteInvitation, String> {
    crate::remote::remote_tunnel_pair(app.clone())
}

pub fn remote_tunnel_connect(app: &AppHandle) -> Result<(RemoteStatus, RemoteInvitation), String> {
    crate::async_runtime::block_on(crate::remote::remote_tunnel_connect(app.clone()))
}

pub fn remote_usb_devices() -> Result<Vec<UsbDevice>, String> {
    crate::async_runtime::block_on(crate::remote::remote_usb_devices())
}

pub fn remote_usb_connect(app: &AppHandle, serial: &str) -> Result<RemoteStatus, String> {
    crate::async_runtime::block_on(crate::remote::remote_usb_connect(
        app.clone(),
        serial.to_owned(),
    ))
}

pub fn remote_usb_disconnect(app: &AppHandle) -> RemoteStatus {
    crate::async_runtime::block_on(crate::remote::remote_usb_disconnect(app.clone()))
}

pub fn remote_approve(app: &AppHandle, code: &str, control: bool) -> Result<(), String> {
    crate::remote::remote_approve(app.clone(), code.to_owned(), control)
}

pub fn remote_cancel_pairing(app: &AppHandle) {
    crate::remote::remote_cancel_pairing(app.clone());
}

pub fn remote_revoke(app: &AppHandle, id: &str) -> Result<(), String> {
    crate::remote::remote_revoke(app.clone(), id.to_owned())
}

/// Live Velum MCP / Agent Tools bridge status and provider registrations.
pub fn agent_tools_status(app: &AppHandle) -> serde_json::Value {
    crate::tool_bridge::agent_tools_status(app.clone())
}

/// Saves granular MCP / Agent Tools capability permissions and returns updated status.
pub fn agent_tools_configure(
    app: &AppHandle,
    permissions: ToolBridgePermissions,
) -> Result<serde_json::Value, String> {
    crate::tool_bridge::agent_tools_configure(app.clone(), permissions)
}

/// Disconnects Velum's MCP entry from a config-file provider (e.g. Muse, Antigravity).
pub fn agent_tools_disconnect(
    app: &AppHandle,
    provider: Provider,
) -> Result<serde_json::Value, String> {
    crate::tool_bridge::agent_tools_disconnect(app.clone(), provider)
}

/// Probes host filesystem read (and optional write) access for the workspace.
pub fn workspace_check(
    app: &AppHandle,
    workspace: &str,
    write: bool,
    session_id: Option<&str>,
) -> WorkspaceAccess {
    crate::app_context::workspace_check_sync(app, workspace, write, session_id)
}

/// Builds a sanitized diagnostics snapshot (never includes credentials or prompts).
pub fn app_diagnostics(
    app: &AppHandle,
    workspace: &str,
    session_id: Option<&str>,
) -> serde_json::Value {
    crate::app_context::diagnostics(app, workspace, session_id)
}

/// Syncs approval mode (`yolo`) on an idle backend conversation session.
pub fn set_permissions(
    app: &AppHandle,
    session_id: &str,
    yolo: bool,
) -> Result<serde_json::Value, String> {
    crate::runner::agent_set_permissions(app.clone(), app.state(), session_id.to_owned(), yolo)
}

/// Starts an explicit diagnostic turn checking live agent workspace access.
pub fn check_access(app: &AppHandle, session_id: &str, yolo: bool) -> Result<(), String> {
    crate::runner::agent_check_access(app.clone(), app.state(), session_id.to_owned(), yolo)
        .map(|_| ())
}

/// Manages a conversation's pending message queue (load, pause, resume, remove, edit, clear).
pub fn queue_request(
    app: &AppHandle,
    session_id: &str,
    request: QueueRequest,
) -> Result<QueueSnapshot, String> {
    crate::runner::agent_queue(app.clone(), session_id.to_owned(), request)
}

/// Injects an out-of-band steering message into a running turn.
pub fn steer_session(app: &AppHandle, session_id: &str, text: String) -> Result<(), String> {
    crate::runner::steer_session(app, session_id, text)
}

pub use crate::email::{EmailConfig, EmailMessage, EmailProvider};
pub use crate::gateways::{
    GatewayConfig, GatewayKind, GatewaySnapshot, GatewayStatus, WebhookAction, WebhookRoute,
};
pub use crate::profile_memory::{
    Operation as ProfileMemoryOp, Snapshot as ProfileMemorySnapshot, Target as ProfileMemoryTarget,
};
pub use crate::ui_bridge::{ArtifactAction, ArtifactCard, ArtifactMetric, UiHandler};

pub fn register_ui_handler(handler: UiHandler) {
    crate::ui_bridge::register_handler(handler);
}

pub fn profile_memory_snapshot(app: &AppHandle) -> ProfileMemorySnapshot {
    app.state::<crate::profile_memory::ProfileMemoryState>()
        .snapshot()
}

pub fn profile_memory_apply(
    app: &AppHandle,
    target: ProfileMemoryTarget,
    ops: &[ProfileMemoryOp],
) -> Result<serde_json::Value, String> {
    app.state::<crate::profile_memory::ProfileMemoryState>()
        .apply_batch(target, ops)
}

pub fn session_fts_search(
    app: &AppHandle,
    query: &str,
    workspace: Option<&str>,
    limit: usize,
) -> Result<serde_json::Value, String> {
    app.state::<crate::session_fts::SessionFtsState>()
        .search(query, workspace, limit)
}

pub fn gateways_snapshot(app: &AppHandle) -> GatewaySnapshot {
    app.state::<crate::gateways::GatewayState>().snapshot()
}

pub fn gateways_statuses(app: &AppHandle) -> Vec<GatewayStatus> {
    app.state::<crate::gateways::GatewayState>().statuses()
}

pub fn save_gateway(app: &AppHandle, gw: GatewayConfig) -> Result<GatewayConfig, String> {
    app.state::<crate::gateways::GatewayState>()
        .save_gateway(gw)
}

pub fn delete_gateway(app: &AppHandle, id: &str) -> Result<(), String> {
    app.state::<crate::gateways::GatewayState>()
        .delete_gateway(id)
}

pub fn test_gateway(app: &AppHandle, id: &str, text: &str) -> Result<(), String> {
    app.state::<crate::gateways::GatewayState>()
        .send_outbound(id, text)
}

pub use crate::email::{
    EmailAction, EmailAttachmentMeta, EmailFolder, EmailListPage, EmailSignIn, EmailSummary,
    SendEmailOptions, DEFAULT_MAX_BODY_CHARS,
};
pub use crate::gateways::EmailAccountSummary;

pub fn finish_email_sign_in(
    app: &AppHandle,
    gw: GatewayConfig,
    sign_in: EmailSignIn,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<GatewayConfig, String> {
    let tokens = sign_in.wait()?;
    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err("Email sign-in cancelled.".into());
    }
    app.state::<crate::gateways::GatewayState>()
        .finish_email_connection(gw, tokens)
}

pub fn email_authorize_url(cfg: &EmailConfig) -> Result<String, String> {
    crate::email::authorize_url(cfg, "velum-email")
}

pub fn connect_email(
    app: &AppHandle,
    gw: GatewayConfig,
    code: &str,
) -> Result<GatewayConfig, String> {
    app.state::<crate::gateways::GatewayState>()
        .connect_email(gw, code)
}

pub fn list_email_accounts(app: &AppHandle) -> Vec<EmailAccountSummary> {
    app.state::<crate::gateways::GatewayState>()
        .list_email_accounts()
}

pub fn list_email(
    app: &AppHandle,
    gateway_id: &str,
    query: &str,
    limit: usize,
) -> Result<Vec<EmailMessage>, String> {
    app.state::<crate::gateways::GatewayState>()
        .list_email(gateway_id, query, limit)
}

pub fn list_email_page(
    app: &AppHandle,
    gateway_id: &str,
    folder: Option<EmailFolder>,
    query: &str,
    limit: usize,
    page_token: Option<&str>,
    include_body: bool,
) -> Result<EmailListPage, String> {
    app.state::<crate::gateways::GatewayState>()
        .list_email_page(gateway_id, folder, query, limit, page_token, include_body)
}

pub fn read_email(
    app: &AppHandle,
    gateway_id: &str,
    message_id: &str,
) -> Result<EmailMessage, String> {
    app.state::<crate::gateways::GatewayState>()
        .read_email(gateway_id, message_id)
}

pub fn read_email_opts(
    app: &AppHandle,
    gateway_id: &str,
    message_id: &str,
    max_body_chars: Option<usize>,
) -> Result<EmailMessage, String> {
    app.state::<crate::gateways::GatewayState>()
        .read_email_opts(gateway_id, message_id, max_body_chars)
}

pub fn read_email_thread(
    app: &AppHandle,
    gateway_id: &str,
    thread_id: &str,
    max_body_chars: Option<usize>,
) -> Result<Vec<EmailMessage>, String> {
    app.state::<crate::gateways::GatewayState>()
        .read_email_thread(gateway_id, thread_id, max_body_chars)
}

pub fn modify_email(
    app: &AppHandle,
    gateway_id: &str,
    message_id: &str,
    action: EmailAction,
) -> Result<String, String> {
    app.state::<crate::gateways::GatewayState>()
        .modify_email(gateway_id, message_id, action)
}

pub fn send_email(
    app: &AppHandle,
    gateway_id: &str,
    to: &str,
    subject: &str,
    body: &str,
) -> Result<String, String> {
    app.state::<crate::gateways::GatewayState>()
        .send_email(gateway_id, to, subject, body)
}

pub fn send_email_opts(
    app: &AppHandle,
    gateway_id: &str,
    opts: &SendEmailOptions,
) -> Result<(String, String), String> {
    app.state::<crate::gateways::GatewayState>()
        .send_email_opts(gateway_id, opts)
}
pub fn save_webhook(app: &AppHandle, route: WebhookRoute) -> Result<WebhookRoute, String> {
    app.state::<crate::gateways::GatewayState>()
        .save_webhook(route)
}

pub fn delete_webhook(app: &AppHandle, id: &str) -> Result<(), String> {
    app.state::<crate::gateways::GatewayState>()
        .delete_webhook(id)
}

pub fn subagents_list(app: &AppHandle) -> serde_json::Value {
    app.state::<crate::subagents::SubagentState>().list()
}

pub fn subagents_stop(app: &AppHandle, id: &str) -> Result<serde_json::Value, String> {
    app.state::<crate::subagents::SubagentState>().stop(id)
}

pub use crate::market::{MarketItem, MarketKind};
pub use crate::routines::{
    DeliveryTarget as RoutineDelivery, Routine, RoutineRun, RoutinesSnapshot,
};

pub fn routines_snapshot(app: &AppHandle) -> RoutinesSnapshot {
    app.state::<crate::routines::RoutinesState>().snapshot()
}

pub fn routines_running_ids(app: &AppHandle) -> Vec<String> {
    app.state::<crate::routines::RoutinesState>().running_ids()
}

pub fn routines_set_enabled(app: &AppHandle, enabled: bool) -> Result<RoutinesSnapshot, String> {
    app.state::<crate::routines::RoutinesState>()
        .set_scheduler_enabled(enabled)
}

pub fn save_routine(app: &AppHandle, routine: Routine) -> Result<Routine, String> {
    app.state::<crate::routines::RoutinesState>()
        .save_routine(routine)
}

pub fn toggle_routine(
    app: &AppHandle,
    id: &str,
    enabled: bool,
) -> Result<RoutinesSnapshot, String> {
    app.state::<crate::routines::RoutinesState>()
        .toggle_routine(id, enabled)
}

pub fn update_routine_notepad(
    app: &AppHandle,
    id: &str,
    content: String,
) -> Result<Routine, String> {
    app.state::<crate::routines::RoutinesState>()
        .update_notepad(id, content)
}

pub fn delete_routine(app: &AppHandle, id: &str) -> Result<RoutinesSnapshot, String> {
    app.state::<crate::routines::RoutinesState>()
        .delete_routine(id)
}

pub fn run_routine_now(app: &AppHandle, id: &str) -> Result<serde_json::Value, String> {
    app.state::<crate::routines::RoutinesState>().run_now(id)
}

pub fn stop_routine(app: &AppHandle, id: &str) -> Result<serde_json::Value, String> {
    app.state::<crate::routines::RoutinesState>().stop(id)
}

pub fn market_catalog(app: &AppHandle) -> Vec<MarketItem> {
    crate::market::catalog(app)
}

pub use crate::self_improve::{
    LearningEvent, SelfImproveConfig, SelfImproveSnapshot, SelfImproveStats,
};

pub fn market_install(
    app: &AppHandle,
    item_id: &str,
    workspace: &str,
) -> Result<serde_json::Value, String> {
    crate::market::install(app, item_id, workspace)
}

pub fn self_improve_snapshot(app: &AppHandle) -> SelfImproveSnapshot {
    app.state::<crate::self_improve::SelfImproveState>()
        .snapshot()
}

pub fn self_improve_update_config(
    app: &AppHandle,
    config: SelfImproveConfig,
) -> SelfImproveSnapshot {
    app.state::<crate::self_improve::SelfImproveState>()
        .update_config(config)
}

pub use crate::gojo::{
    DoctorCheck as GojoDoctorCheck, DoctorReport as GojoDoctorReport, StudioInfo as GojoStudioInfo,
};
pub use crate::velum_forge::{ForgeAssetInfo, ForgeDoctorReport};

pub fn self_improve_reflect_now(
    app: &AppHandle,
    session_id: String,
    workspace: String,
    provider: Provider,
    model: Option<String>,
    excerpt: String,
) -> Result<serde_json::Value, String> {
    crate::self_improve::spawn_reflection(
        app.clone(),
        session_id,
        workspace,
        provider,
        model,
        excerpt,
    )
}

pub fn gojo_doctor(app: &AppHandle, workspace: &str) -> GojoDoctorReport {
    app.state::<crate::gojo::GojoState>()
        .doctor(std::path::Path::new(workspace))
}

pub fn gojo_pull(app: &AppHandle, workspace: &str) -> Result<serde_json::Value, String> {
    app.state::<crate::gojo::GojoState>().pull_scripts(
        std::path::Path::new(workspace),
        "",
        Vec::new(),
        25,
    )
}

pub fn gojo_push(
    app: &AppHandle,
    workspace: &str,
    dry_run: bool,
    create_missing: bool,
) -> Result<serde_json::Value, String> {
    app.state::<crate::gojo::GojoState>().push_scripts(
        std::path::Path::new(workspace),
        "",
        Vec::new(),
        dry_run,
        create_missing,
    )
}

pub fn gojo_inspect_tree(app: &AppHandle) -> Result<serde_json::Value, String> {
    app.state::<crate::gojo::GojoState>()
        .inspect_place_tree("", Vec::new(), 4, 300, false)
}

pub fn gojo_snapshot(
    app: &AppHandle,
    workspace: &str,
    label: &str,
) -> Result<serde_json::Value, String> {
    app.state::<crate::gojo::GojoState>()
        .snapshot_scripts(std::path::Path::new(workspace), label)
}

pub fn gojo_playtest(app: &AppHandle, action: &str) -> Result<serde_json::Value, String> {
    app.state::<crate::gojo::GojoState>().playtest("", action)
}

pub fn gojo_read_output(app: &AppHandle, max_lines: usize) -> Result<serde_json::Value, String> {
    app.state::<crate::gojo::GojoState>()
        .read_output("", max_lines)
}

pub fn gojo_create_instance(
    app: &AppHandle,
    class_name: &str,
    parent_path: &str,
    name: &str,
    properties: serde_json::Map<String, serde_json::Value>,
) -> Result<serde_json::Value, String> {
    app.state::<crate::gojo::GojoState>().create_instance(
        "",
        class_name,
        parent_path,
        name,
        properties,
    )
}

pub fn gojo_delete_instance(app: &AppHandle, path: &str) -> Result<serde_json::Value, String> {
    app.state::<crate::gojo::GojoState>()
        .delete_instance("", path)
}

pub fn gojo_execute_luau(app: &AppHandle, code: &str) -> Result<serde_json::Value, String> {
    app.state::<crate::gojo::GojoState>().execute_luau(code, "")
}

pub fn gojo_restore(
    app: &AppHandle,
    workspace: &str,
    snapshot_id: &str,
) -> Result<serde_json::Value, String> {
    app.state::<crate::gojo::GojoState>()
        .restore_scripts(std::path::Path::new(workspace), snapshot_id)
}

pub fn gojo_inspect_tree_opts(
    app: &AppHandle,
    scripts_only: bool,
) -> Result<serde_json::Value, String> {
    app.state::<crate::gojo::GojoState>()
        .inspect_place_tree("", Vec::new(), 5, 450, scripts_only)
}

pub fn gojo_install_plugin() -> Result<String, String> {
    crate::gojo::install_plugin().map(|p| p.display().to_string())
}

pub fn gojo_inspect_instance(app: &AppHandle, path: &str) -> Result<serde_json::Value, String> {
    app.state::<crate::gojo::GojoState>()
        .inspect_instance("", path)
}

pub fn gojo_pull_single_script(
    app: &AppHandle,
    workspace: &str,
    path: &str,
) -> Result<serde_json::Value, String> {
    app.state::<crate::gojo::GojoState>()
        .pull_single_script_to_workspace(std::path::Path::new(workspace), "", path)
}

pub fn gojo_push_single_file(
    app: &AppHandle,
    workspace: &str,
    file_path: &str,
    create_missing: bool,
) -> Result<serde_json::Value, String> {
    app.state::<crate::gojo::GojoState>().push_single_file(
        std::path::Path::new(workspace),
        std::path::Path::new(file_path),
        "",
        create_missing,
    )
}

/// True when the Velum Gojo plugin model is present (and current) in
/// Studio's Plugins folder. The bridge server installs it automatically.
pub fn gojo_plugin_installed() -> bool {
    crate::gojo::plugin_installed()
}

pub fn forge_doctor(workspace: &str) -> ForgeDoctorReport {
    crate::velum_forge::doctor(std::path::Path::new(workspace))
}

pub fn forge_new_asset(
    workspace: &str,
    kind: &str,
    name: &str,
    detail_tier: &str,
) -> Result<serde_json::Value, String> {
    crate::velum_forge::new_asset(
        std::path::Path::new(workspace),
        kind,
        name,
        detail_tier,
        false,
        false,
        false,
        false,
    )
}

pub fn forge_run_qa(workspace: &str, asset_script: &str) -> Result<serde_json::Value, String> {
    crate::velum_forge::run_qa(
        std::path::Path::new(workspace),
        asset_script,
        "auto",
        "",
        false,
        false,
    )
}

pub fn forge_run_bake(workspace: &str, bake_script: &str) -> Result<serde_json::Value, String> {
    crate::velum_forge::run_bake(
        std::path::Path::new(workspace),
        bake_script,
        false,
        false,
        "auto",
    )
}

pub fn forge_sync_skills(app: &AppHandle, workspace: &str) -> Result<serde_json::Value, String> {
    crate::velum_forge::sync_forge_skills(app, std::path::Path::new(workspace))
}

pub fn beads_snapshot(workspace: &str) -> Result<serde_json::Value, String> {
    crate::beads::snapshot(std::path::Path::new(workspace))
}

pub fn beads_init(workspace: &str, prefix: Option<&str>) -> Result<serde_json::Value, String> {
    crate::beads::init(std::path::Path::new(workspace), prefix)
}

pub fn beads_create(
    workspace: &str,
    title: &str,
    kind: &str,
    priority: u8,
    description: &str,
) -> Result<serde_json::Value, String> {
    let parsed_kind = crate::beads::BeadKind::parse(kind)?;
    let bead = crate::beads::create_bead(
        std::path::Path::new(workspace),
        crate::beads::CreateBeadInput {
            title: title.to_string(),
            description: description.to_string(),
            kind: parsed_kind,
            priority,
            parent_id: None,
            labels: Vec::new(),
            blocked_by: Vec::new(),
        },
    )?;
    serde_json::to_value(bead).map_err(|e| e.to_string())
}

pub fn beads_claim(workspace: &str, id: &str, agent: &str) -> Result<serde_json::Value, String> {
    let bead = crate::beads::claim_bead(std::path::Path::new(workspace), id, agent)?;
    serde_json::to_value(bead).map_err(|e| e.to_string())
}

pub fn beads_close(
    workspace: &str,
    id: &str,
    summary: Option<&str>,
    burn: bool,
) -> Result<serde_json::Value, String> {
    crate::beads::close_bead(std::path::Path::new(workspace), id, summary, burn)
}

pub fn beads_reopen(workspace: &str, id: &str) -> Result<serde_json::Value, String> {
    let bead = crate::beads::reopen_bead(std::path::Path::new(workspace), id)?;
    serde_json::to_value(bead).map_err(|e| e.to_string())
}

pub fn beads_pour_molecule(
    workspace: &str,
    template: &str,
    title: &str,
) -> Result<serde_json::Value, String> {
    let tpl = crate::beads::builtin_molecule(template)
        .ok_or_else(|| format!("Unknown molecule template `{template}`."))?;
    crate::beads::pour_molecule(std::path::Path::new(workspace), &tpl, title, 1)
}

pub fn beads_remember(workspace: &str, key: &str, fact: &str) -> Result<serde_json::Value, String> {
    let entry = crate::beads::remember(std::path::Path::new(workspace), key, fact, Vec::new())?;
    serde_json::to_value(entry).map_err(|e| e.to_string())
}

pub fn beads_sync(workspace: &str) -> Result<serde_json::Value, String> {
    crate::beads::reconcile_jsonl(std::path::Path::new(workspace))
}

pub fn beads_compact(workspace: &str) -> Result<serde_json::Value, String> {
    crate::beads::compact_closed(std::path::Path::new(workspace))
}

pub fn beads_pin_hook(
    workspace: &str,
    agent: &str,
    bead_id: &str,
    role: Option<&str>,
    handoff_note: Option<&str>,
) -> Result<serde_json::Value, String> {
    let hook = crate::beads::pin_hook(
        std::path::Path::new(workspace),
        agent,
        bead_id,
        role,
        None,
        None,
        handoff_note,
    )?;
    serde_json::to_value(hook).map_err(|e| e.to_string())
}

pub fn beads_clear_hook(workspace: &str, agent: &str) -> Result<serde_json::Value, String> {
    crate::beads::clear_hook(std::path::Path::new(workspace), agent)
}

pub fn beads_assign(
    workspace: &str,
    bead_id: &str,
    assignee: Option<&str>,
) -> Result<serde_json::Value, String> {
    let bead = crate::beads::assign_bead(std::path::Path::new(workspace), bead_id, assignee)?;
    serde_json::to_value(bead).map_err(|e| e.to_string())
}

#[allow(clippy::too_many_arguments)]
pub fn beads_handoff(
    app: &AppHandle,
    workspace: &str,
    id: &str,
    from_agent: Option<&str>,
    to_agent: &str,
    to_role: Option<&str>,
    handoff_note: &str,
    reason: &str,
    pin_target: bool,
    send_mail: bool,
) -> Result<serde_json::Value, String> {
    let bead = crate::beads::handoff_bead(
        std::path::Path::new(workspace),
        id,
        from_agent,
        to_agent,
        to_role,
        handoff_note,
        reason,
        pin_target,
        send_mail,
    )?;
    crate::convoy_runner::emit_beads_changed(app, workspace);
    serde_json::to_value(bead).map_err(|e| e.to_string())
}

pub fn beads_release(
    app: &AppHandle,
    workspace: &str,
    id: &str,
    agent: &str,
) -> Result<serde_json::Value, String> {
    let ws = std::path::Path::new(workspace);
    let bead = crate::beads::release_bead(ws, id)?;
    let clean_agent = agent.trim();
    if !clean_agent.is_empty() {
        let _ = crate::beads::clear_hook(ws, clean_agent);
    }
    crate::convoy_runner::emit_beads_changed(app, workspace);
    serde_json::to_value(bead).map_err(|e| e.to_string())
}

pub fn beads_escalate(
    app: &AppHandle,
    workspace: &str,
    id: &str,
    from_agent: Option<&str>,
    note: &str,
) -> Result<serde_json::Value, String> {
    let ws = std::path::Path::new(workspace);
    let cfg = crate::beads_policy::current_config(app);
    let specialist = cfg.specialist_provider.clone();
    let effective_note = if note.trim().is_empty() {
        format!("Escalated to specialist `{specialist}`.")
    } else {
        note.trim().to_owned()
    };
    let _ = crate::beads::handoff_bead(
        ws,
        id,
        from_agent,
        &specialist,
        Some(TriadRole::Specialist.gas_town_role()),
        &effective_note,
        "manual_escalation",
        false,
        true,
    )?;
    let bead = crate::beads::add_label(ws, id, "escalated")?;
    if !cfg.orchestrator_provider.eq_ignore_ascii_case(&specialist) {
        let from_label = from_agent
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("user");
        let _ = crate::beads::send_mail(
            ws,
            from_label,
            &cfg.orchestrator_provider,
            &format!("Escalated {id} to {specialist}"),
            &effective_note,
            Some(id),
        );
    }
    if let Some(policy_state) = app.try_state::<crate::beads_policy::BeadsPolicyState>() {
        policy_state.record_escalation(app, id, from_agent.unwrap_or("user"), &specialist);
    }
    crate::convoy_runner::emit_beads_changed(app, workspace);
    serde_json::to_value(bead).map_err(|e| e.to_string())
}

pub fn beads_ack_mail(
    app: &AppHandle,
    workspace: &str,
    mail_id: &str,
) -> Result<serde_json::Value, String> {
    let acked = crate::beads::ack_mail(std::path::Path::new(workspace), mail_id)?;
    crate::convoy_runner::emit_beads_changed(app, workspace);
    Ok(serde_json::json!({ "ok": true, "id": mail_id, "acked": acked }))
}

pub fn beads_send_mail(
    app: &AppHandle,
    workspace: &str,
    from: &str,
    to: &str,
    subject: &str,
    body: &str,
    bead_id: Option<&str>,
) -> Result<serde_json::Value, String> {
    let msg = crate::beads::send_mail(
        std::path::Path::new(workspace),
        from,
        to,
        subject,
        body,
        bead_id,
    )?;
    crate::convoy_runner::emit_beads_changed(app, workspace);
    serde_json::to_value(msg).map_err(|e| e.to_string())
}

pub fn beads_add_note(
    app: &AppHandle,
    workspace: &str,
    id: &str,
    note: &str,
) -> Result<serde_json::Value, String> {
    let bead = crate::beads::add_note(std::path::Path::new(workspace), id, note)?;
    crate::convoy_runner::emit_beads_changed(app, workspace);
    serde_json::to_value(bead).map_err(|e| e.to_string())
}

pub use crate::beads_policy::{
    BeadsComplianceStats, BeadsEnforcementMode, BeadsPolicySnapshot, BeadsTriadConfig,
    ComplianceEvent, ResolvedBeadRoute, TriadRole,
};

pub fn beads_policy_snapshot(app: &AppHandle) -> BeadsPolicySnapshot {
    app.try_state::<crate::beads_policy::BeadsPolicyState>()
        .map(|s| s.snapshot())
        .unwrap_or_default()
}

pub fn beads_policy_get(app: &AppHandle) -> BeadsTriadConfig {
    crate::beads_policy::current_config(app)
}

pub fn beads_policy_save(app: &AppHandle, cfg: BeadsTriadConfig) -> BeadsPolicySnapshot {
    if let Some(state) = app.try_state::<crate::beads_policy::BeadsPolicyState>() {
        let _ = state.save_config(cfg);
        let snap = state.snapshot();
        crate::beads_policy::emit_policy_changed(app, &snap);
        return snap;
    }
    BeadsPolicySnapshot {
        config: cfg.normalized(),
        ..Default::default()
    }
}

pub use crate::convoy_runner::{
    ConvoyRunView, ConvoyStartRequest, ConvoyWorkerView, DagNodeView, DagWaveView,
};

pub use crate::convoy_runner::enqueue as beads_convoy_enqueue;

pub fn beads_convoy_start(
    app: &AppHandle,
    req: ConvoyStartRequest,
) -> Result<ConvoyRunView, String> {
    crate::convoy_runner::start(app, req)
}

pub fn beads_convoy_dispatch(
    app: &AppHandle,
    req: ConvoyStartRequest,
    bead_ids: Vec<String>,
) -> Result<ConvoyRunView, String> {
    crate::convoy_runner::dispatch_beads(app, req, bead_ids)
}

pub fn beads_convoy_set_parallel(
    app: &AppHandle,
    workspace: &str,
    max_parallel: usize,
) -> Result<ConvoyRunView, String> {
    crate::convoy_runner::set_max_parallel(app, workspace, max_parallel)
}

pub fn beads_convoy_pause(app: &AppHandle, workspace: &str) -> Result<ConvoyRunView, String> {
    crate::convoy_runner::pause(app, workspace)
}

pub fn beads_convoy_resume(app: &AppHandle, workspace: &str) -> Result<ConvoyRunView, String> {
    crate::convoy_runner::resume(app, workspace)
}

pub fn beads_convoy_stop(app: &AppHandle, workspace: &str) -> Result<ConvoyRunView, String> {
    crate::convoy_runner::stop(app, workspace)
}

pub fn beads_convoy_status(app: &AppHandle, workspace: &str) -> Option<ConvoyRunView> {
    crate::convoy_runner::status(app, workspace)
}

pub fn beads_dag_waves(
    workspace: &str,
    convoy_id: Option<&str>,
) -> Result<Vec<DagWaveView>, String> {
    crate::convoy_runner::dag_waves_for_workspace(std::path::Path::new(workspace), convoy_id)
}

pub fn beads_dag_waves_with_app(
    app: &AppHandle,
    workspace: &str,
    convoy_id: Option<&str>,
) -> Result<Vec<DagWaveView>, String> {
    crate::convoy_runner::dag_waves_for_workspace_with_app(
        app,
        std::path::Path::new(workspace),
        convoy_id,
    )
}
