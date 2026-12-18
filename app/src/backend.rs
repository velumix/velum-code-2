//! Bridge to Velum's agent backend, running headless in this process.
//!
//! The backend is the same runner the WebView app uses (providers, tools,
//! memory, bots); it runs on its own thread and its `agent-event` and
//! `agent-interactions` payloads are decoded here into the few shapes the
//! transcript and approval cards render.
use futures::channel::{mpsc, oneshot};
use serde_json::Value;
use velum_code_lib::headless;

#[allow(unused_imports)]
pub use velum_code_lib::headless::{
    AgentEvent, Answer, ArtifactAction, ArtifactCard, ArtifactMetric, AuthSnapshot,
    AutomationAssignment, AutomationRequest, AutomationView, BotProfile, BotsView, Catalog,
    ClaudeAuthStatus, CodexAuthStatus, Decision, EmailConfig, EmailMessage, EmailProvider,
    ForgeAssetInfo, ForgeDoctorReport, GatewayConfig, GatewayKind, GatewaySnapshot, GatewayStatus,
    GitHubIssue, GitHubPullRequest, GitHubRepoDetails, GitHubUserProfile, GojoDoctorCheck,
    GojoDoctorReport, GojoStudioInfo, KanbanBoard, KanbanCard, KanbanRequest, LearningEvent,
    LimitWindow, MarketItem, MarketKind, MemoryRequest, MemoryView, NewInfo, PluginCatalogView,
    PluginInstalled, PluginPreview, ProfileMemoryOp, ProfileMemorySnapshot, ProfileMemoryTarget,
    Provider, ProviderAccountStatus, ProviderAuthOverview, ProviderInfo, ProviderQuota,
    QueueMessage, QueueRequest, QueueSnapshot, RemoteInvitation, RemoteStatus, Request, Routine,
    RoutineDelivery, RoutineRun, RoutinesSnapshot, RunOptions, SelfImproveConfig,
    SelfImproveSnapshot, SelfImproveStats, SkillCatalogView, SkillGitHubRepo, SkillInstalled,
    SkillLocalDraft, SkillPreview, Snapshot, SubqKeyStatus, Summary, TeamMessage, TeamRequest,
    TeamView, ToolBridgePermissions, UiHandler, UsbDevice, WebhookAction, WebhookRoute,
    WorkspaceAccess,
};

pub use velum_code_lib::headless::{
    open_terminal_path, register_colab_handler, register_ui_handler, resolve_terminal_path,
    user_shell, ColabHandler,
};

pub type AppHandle = velum_code_lib::AppHandle;

/// One message from the backend thread.
pub enum Event {
    /// A runner event: turn, reply, tool or notice.
    Agent(String),
    /// A change to a conversation's pending approvals/questions.
    Interactions(String),
    /// Remote companion access status changed (LAN/Tailscale/Tunnel/USB/pairing).
    RemoteChanged,
    /// Scheduled automation jobs or runs changed.
    AutomationChanged,
    /// A Team Room message was posted or the room was cleared.
    TeamChanged,
    /// An Autonomous Beads Convoy run or worker changed state.
    ConvoyView(Box<ConvoyRunView>),
    BeadsConvoyChanged,
    /// Workspace `.beads/` store mutated (normalized workspace path).
    BeadsChanged(String),
    /// Bot profiles were saved or deleted.
    BotsChanged,
}

static ACTIVE_APP: std::sync::OnceLock<std::sync::Mutex<Option<AppHandle>>> =
    std::sync::OnceLock::new();

fn active_app_slot() -> &'static std::sync::Mutex<Option<AppHandle>> {
    ACTIVE_APP.get_or_init(|| std::sync::Mutex::new(None))
}

/// Runs backend teardown (flushes buffered history, stops tunnels/processes,
/// clears notifications) at most once during app quit or update restart.
pub fn shutdown_active() {
    let app = active_app_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    if let Some(app) = app {
        headless::shutdown(&app);
    }
}

pub fn begin_update(app: &AppHandle) -> Result<(), String> {
    headless::begin_update(app)
}

pub fn cancel_update(app: &AppHandle) {
    headless::cancel_update(app);
}

pub fn flush_history(app: &AppHandle) -> Result<(), String> {
    headless::flush_history(app)
}

/// Starts the backend thread. Resolves to its handle once setup finishes;
/// backend messages stream into the returned receiver.
pub fn start() -> (oneshot::Receiver<AppHandle>, mpsc::UnboundedReceiver<Event>) {
    let (ready_tx, ready_rx) = oneshot::channel();
    let (event_tx, event_rx) = mpsc::unbounded();
    std::thread::Builder::new()
        .name("velum-backend".into())
        .spawn(move || {
            headless::run(move |app| {
                *active_app_slot()
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(app.clone());
                let events = event_tx.clone();
                headless::on_agent_event(&app, move |payload| {
                    let _ = events.unbounded_send(Event::Agent(payload.to_owned()));
                });
                let remote_events = event_tx.clone();
                headless::on_remote_status(&app, move || {
                    let _ = remote_events.unbounded_send(Event::RemoteChanged);
                });
                let auto_events = event_tx.clone();
                headless::on_automation_changed(&app, move || {
                    let _ = auto_events.unbounded_send(Event::AutomationChanged);
                });
                let team_events = event_tx.clone();
                headless::on_team_changed(&app, move || {
                    let _ = team_events.unbounded_send(Event::TeamChanged);
                });
                let convoy_events = event_tx.clone();
                headless::on_beads_convoy_view(&app, move |view| {
                    let _ = convoy_events.unbounded_send(Event::ConvoyView(Box::new(view)));
                });
                let policy_events = event_tx.clone();
                headless::on_beads_policy_changed(&app, move || {
                    let _ = policy_events.unbounded_send(Event::BeadsConvoyChanged);
                });
                let beads_events = event_tx.clone();
                headless::on_beads_changed(&app, move |ws| {
                    let _ = beads_events.unbounded_send(Event::BeadsChanged(ws));
                });
                let bots_events = event_tx.clone();
                headless::on_bots_changed(&app, move || {
                    let _ = bots_events.unbounded_send(Event::BotsChanged);
                });
                headless::on_agent_interactions(&app, move |payload| {
                    let _ = event_tx.unbounded_send(Event::Interactions(payload.to_owned()));
                });
                let _ = ready_tx.send(app);
            })
        })
        .expect("spawn backend thread");
    (ready_rx, event_rx)
}

pub fn new_session(
    app: &AppHandle,
    id: &str,
    workspace: Option<String>,
    provider: Provider,
    options: RunOptions,
    bot: Option<&str>,
) -> Result<NewInfo, String> {
    headless::new_session(app, id, None, workspace, provider, options, bot)
}

pub fn resume_session(
    app: &AppHandle,
    id: &str,
    tab: &str,
    workspace: String,
    provider: Provider,
    options: RunOptions,
) -> Result<NewInfo, String> {
    headless::resume_session(app, id, tab, workspace, provider, options)
}

pub fn send(app: &AppHandle, id: &str, prompt: &str, yolo: bool) -> Result<(), String> {
    headless::send(app, id, prompt, yolo)
}

pub fn stop(app: &AppHandle, id: &str) -> Result<(), String> {
    headless::stop(app, id)
}

/// Model catalog discovery; blocking, so call it from a worker thread.
pub fn models(provider: Provider) -> Catalog {
    headless::models(provider)
}

/// Forces fresh model catalog discovery; blocking, so call it from a worker thread.
pub fn models_refresh(provider: Provider) -> Catalog {
    headless::models_refresh(provider)
}

/// Account-level remaining quota/rate-limit windows; blocking, so call it from a worker thread.
pub fn provider_quota(provider: Provider, refresh: bool) -> ProviderQuota {
    headless::provider_quota(provider, refresh)
}

/// Pre-warms a provider CLI and fills its model catalog cache; call from a worker thread.
pub fn warmup(provider: Provider) -> Catalog {
    headless::warmup(provider)
}

/// Every provider with its CLI presence; scans PATH, so call it from a worker.
pub fn providers() -> Vec<ProviderInfo> {
    headless::providers()
}

/// Changes the active conversation's model or reasoning level.
pub fn configure(app: &AppHandle, tab: &str, options: RunOptions) -> Result<(), String> {
    headless::configure(app, tab, options)
}

/// Saved conversations for the sidebar; blocking, so call it from a worker.
pub fn history(app: &AppHandle, limit: usize) -> Vec<Summary> {
    headless::history(app, limit)
}

pub fn history_forget(app: &AppHandle, tab_id: &str) -> Result<(), String> {
    headless::history_forget(app, tab_id)
}

/// Answers an approval or question on a conversation.
pub fn respond(app: &AppHandle, id: &str, decision: Decision) -> Result<Snapshot, String> {
    headless::respond(app, id, decision)
}

/// One kanban board request; blocking file IO, so call it from a worker.
pub fn kanban(
    app: &AppHandle,
    workspace: &str,
    request: KanbanRequest,
) -> Result<KanbanBoard, String> {
    headless::kanban(app, workspace, request)
}

/// Creates a backlog card titled `title`; blocking, so call it from a worker.
pub fn kanban_create(app: &AppHandle, workspace: &str, title: &str) -> Result<KanbanBoard, String> {
    headless::kanban_create(app, workspace, title)
}

pub fn kanban_create_scheduled(
    app: &AppHandle,
    workspace: &str,
    title: &str,
    description: &str,
    assignment: AutomationAssignment,
) -> Result<KanbanBoard, String> {
    headless::kanban_create_scheduled(app, workspace, title, description, assignment)
}

pub fn automation_view(
    app: &AppHandle,
    request: AutomationRequest,
) -> Result<AutomationView, String> {
    headless::automation_view(app, request)
}

/// One Team Room request (list, post, clear); blocking file IO, worker only.
pub fn team_view(app: &AppHandle, request: TeamRequest) -> Result<TeamView, String> {
    headless::team_view(app, request)
}

pub fn automation_preview(app: &AppHandle, cron: &str, timezone: &str) -> Result<Vec<u64>, String> {
    headless::automation_preview(app, cron, timezone)
}

/// Generates a valid UUID v4 identifier for a new bot profile.
pub fn new_bot_id() -> String {
    headless::new_bot_id()
}

/// Every bot profile; blocking file IO, so call it from a worker.
pub fn bots(app: &AppHandle) -> Result<BotsView, String> {
    headless::bots(app)
}

/// Creates or updates a bot profile; blocking file IO, so call it from a worker.
pub fn bots_save(app: &AppHandle, profile: BotProfile) -> Result<BotsView, String> {
    headless::bots_save(app, profile)
}

/// Removes a bot registration; blocking file IO, so call it from a worker.
pub fn bots_delete(app: &AppHandle, id: &str, revision: &str) -> Result<BotsView, String> {
    headless::bots_delete(app, id, revision)
}

/// Restores a removed bot registration; blocking file IO, worker only.
pub fn bots_restore(app: &AppHandle, id: &str) -> Result<BotsView, String> {
    headless::bots_restore(app, id)
}

/// Queries or mutates one bot's private memory vault; blocking file IO.
pub fn bots_memory(
    app: &AppHandle,
    id: &str,
    workspace: &str,
    request: MemoryRequest,
) -> Result<MemoryView, String> {
    headless::bots_memory(app, id, workspace, request)
}

/// Renders the exact `<velum-bot>` identity prompt injected for a bot profile.
pub fn bots_context(app: &AppHandle, profile: &BotProfile) -> Result<String, String> {
    headless::bots_context(app, profile)
}

/// Returns `(soul.md, agent.md)` paths on disk so Velum can open them in the code editor.
pub fn bots_files(
    app: &AppHandle,
    id: &str,
) -> Result<(std::path::PathBuf, std::path::PathBuf), String> {
    headless::bots_files(app, id)
}

/// Validates a bot cron schedule + IANA timezone, returning next due Unix seconds.
pub fn bots_next_due(cron: &str, timezone: &str) -> Result<u64, String> {
    headless::bots_next_due(cron, timezone)
}

/// Opens a bot's files (or memory vault) in Explorer.
pub fn bots_open(app: &AppHandle, id: &str, memory: bool) -> Result<(), String> {
    headless::bots_open(app, id, memory)
}

/// One memory-vault request; blocking file IO, so call it from a worker.
pub fn memory(
    app: &AppHandle,
    workspace: &str,
    request: MemoryRequest,
) -> Result<MemoryView, String> {
    headless::memory(app, workspace, request)
}

/// Opens the shared memory vault in Explorer.
pub fn memory_open(app: &AppHandle) -> Result<(), String> {
    headless::memory_open(app)
}

/// Opens a folder or file with the system handler.
pub fn open_path(app: &AppHandle, path: &str) -> Result<(), String> {
    headless::open_path(app, path)
}

/// The saved UI preferences profile, if any.
pub fn preferences(app: &AppHandle) -> Result<Option<Value>, String> {
    headless::preferences(app)
}

/// Persists this shell's settings inside the shared preferences profile.
pub fn save_shell_preferences(app: &AppHandle, gpui: Value) -> Result<(), String> {
    headless::save_shell_preferences(app, gpui)
}

pub fn plugins_list(app: &AppHandle) -> Vec<PluginInstalled> {
    headless::plugins_list(app)
}

pub fn plugins_preview(
    app: &AppHandle,
    repository: &str,
    commit: Option<&str>,
) -> Result<PluginPreview, String> {
    headless::plugins_preview(app, repository, commit)
}

pub fn plugins_install(
    app: &AppHandle,
    repository: &str,
    reviewed_digest: &str,
) -> Result<(), String> {
    headless::plugins_install(app, repository, reviewed_digest)
}

pub fn plugins_enable(app: &AppHandle, id: &str, enabled: bool) -> Result<(), String> {
    headless::plugins_enable(app, id, enabled)
}

pub fn plugins_remove(app: &AppHandle, id: &str) -> Result<(), String> {
    headless::plugins_remove(app, id)
}

pub fn plugins_catalog(app: &AppHandle, refresh: bool) -> PluginCatalogView {
    headless::plugins_catalog(app, refresh)
}

pub fn skills_list(app: &AppHandle) -> Vec<SkillInstalled> {
    headless::skills_list(app)
}

pub fn skills_catalog(app: &AppHandle, refresh: bool) -> SkillCatalogView {
    headless::skills_catalog(app, refresh)
}

pub fn skills_search_github(query: &str) -> Result<Vec<SkillGitHubRepo>, String> {
    headless::skills_search_github(query)
}

pub fn skills_preview(
    app: &AppHandle,
    repository: &str,
    commit: Option<&str>,
) -> Result<SkillPreview, String> {
    headless::skills_preview(app, repository, commit)
}

pub fn skills_install(
    app: &AppHandle,
    repository: &str,
    reviewed_digest: &str,
) -> Result<(), String> {
    headless::skills_install(app, repository, reviewed_digest)
}

pub fn skills_enable(app: &AppHandle, id: &str, enabled: bool) -> Result<(), String> {
    headless::skills_enable(app, id, enabled)
}

pub fn skills_remove(app: &AppHandle, id: &str) -> Result<(), String> {
    headless::skills_remove(app, id)
}

pub fn skills_save_local(
    app: &AppHandle,
    draft: SkillLocalDraft,
) -> Result<SkillInstalled, String> {
    headless::skills_save_local(app, draft)
}

pub fn configure_skills(
    app: &AppHandle,
    tab_id: &str,
    skill_ids: Vec<String>,
) -> Result<Vec<String>, String> {
    headless::configure_skills(app, tab_id, skill_ids)
}

pub fn remote_status(app: &AppHandle) -> RemoteStatus {
    headless::remote_status(app)
}

pub fn remote_lan_check(app: &AppHandle) -> RemoteStatus {
    headless::remote_lan_check(app)
}

pub fn remote_lan_enable(app: &AppHandle, enabled: bool) -> Result<RemoteStatus, String> {
    headless::remote_lan_enable(app, enabled)
}

pub fn remote_lan_pair(app: &AppHandle) -> Result<RemoteInvitation, String> {
    headless::remote_lan_pair(app)
}

pub fn remote_lan_connect(app: &AppHandle) -> Result<(RemoteStatus, RemoteInvitation), String> {
    headless::remote_lan_connect(app)
}

pub fn remote_check_tailscale(app: &AppHandle) -> RemoteStatus {
    headless::remote_check_tailscale(app)
}

pub fn remote_enable(app: &AppHandle, enabled: bool) -> Result<RemoteStatus, String> {
    headless::remote_enable(app, enabled)
}

pub fn remote_pair(app: &AppHandle) -> Result<RemoteInvitation, String> {
    headless::remote_pair(app)
}

pub fn remote_tailscale_connect(
    app: &AppHandle,
) -> Result<(RemoteStatus, RemoteInvitation), String> {
    headless::remote_tailscale_connect(app)
}

pub fn remote_tunnel_enable(app: &AppHandle, enabled: bool) -> Result<RemoteStatus, String> {
    headless::remote_tunnel_enable(app, enabled)
}

pub fn remote_tunnel_pair(app: &AppHandle) -> Result<RemoteInvitation, String> {
    headless::remote_tunnel_pair(app)
}

pub fn remote_tunnel_connect(app: &AppHandle) -> Result<(RemoteStatus, RemoteInvitation), String> {
    headless::remote_tunnel_connect(app)
}

pub fn remote_usb_devices() -> Result<Vec<UsbDevice>, String> {
    headless::remote_usb_devices()
}

pub fn remote_usb_connect(app: &AppHandle, serial: &str) -> Result<RemoteStatus, String> {
    headless::remote_usb_connect(app, serial)
}

pub fn remote_usb_disconnect(app: &AppHandle) -> RemoteStatus {
    headless::remote_usb_disconnect(app)
}

pub fn remote_approve(app: &AppHandle, code: &str, control: bool) -> Result<(), String> {
    headless::remote_approve(app, code, control)
}

pub fn remote_cancel_pairing(app: &AppHandle) {
    headless::remote_cancel_pairing(app);
}

pub fn remote_revoke(app: &AppHandle, id: &str) -> Result<(), String> {
    headless::remote_revoke(app, id)
}

pub fn agent_tools_status(app: &AppHandle) -> Value {
    headless::agent_tools_status(app)
}

pub fn agent_tools_configure(
    app: &AppHandle,
    permissions: ToolBridgePermissions,
) -> Result<Value, String> {
    headless::agent_tools_configure(app, permissions)
}

pub fn agent_tools_disconnect(app: &AppHandle, provider: Provider) -> Result<Value, String> {
    headless::agent_tools_disconnect(app, provider)
}

pub fn workspace_check(
    app: &AppHandle,
    workspace: &str,
    write: bool,
    session_id: Option<&str>,
) -> WorkspaceAccess {
    headless::workspace_check(app, workspace, write, session_id)
}

pub fn app_diagnostics(app: &AppHandle, workspace: &str, session_id: Option<&str>) -> Value {
    headless::app_diagnostics(app, workspace, session_id)
}

pub fn set_permissions(app: &AppHandle, session_id: &str, yolo: bool) -> Result<Value, String> {
    headless::set_permissions(app, session_id, yolo)
}

pub fn check_access(app: &AppHandle, session_id: &str, yolo: bool) -> Result<(), String> {
    headless::check_access(app, session_id, yolo)
}

pub fn queue_request(
    app: &AppHandle,
    session_id: &str,
    request: QueueRequest,
) -> Result<QueueSnapshot, String> {
    headless::queue_request(app, session_id, request)
}

pub fn new_auth_session_id() -> String {
    headless::new_auth_session_id()
}

pub fn provider_auth_overview(app: &AppHandle) -> ProviderAuthOverview {
    headless::provider_auth_overview(app)
}

pub fn claude_auth_logout() -> Result<ClaudeAuthStatus, String> {
    headless::claude_auth_logout()
}

pub fn claude_login_start(app: &AppHandle, id: &str, mode: Option<&str>) -> Result<(), String> {
    headless::claude_login_start(app, id, mode)
}

pub fn claude_login_status(app: &AppHandle, id: &str) -> Result<AuthSnapshot, String> {
    headless::claude_login_status(app, id)
}

pub fn claude_login_cancel(app: &AppHandle, id: &str) {
    headless::claude_login_cancel(app, id);
}

pub fn antigravity_login_start(app: &AppHandle, id: &str) -> Result<(), String> {
    headless::antigravity_login_start(app, id)
}

pub fn antigravity_login_status(app: &AppHandle, id: &str) -> Result<AuthSnapshot, String> {
    headless::antigravity_login_status(app, id)
}

pub fn antigravity_login_submit(app: &AppHandle, id: &str, code: &str) -> Result<(), String> {
    headless::antigravity_login_submit(app, id, code)
}

pub fn antigravity_login_cancel(app: &AppHandle, id: &str) {
    headless::antigravity_login_cancel(app, id);
}

pub fn codex_login_start(app: &AppHandle, id: &str, mode: Option<&str>) -> Result<(), String> {
    headless::codex_login_start(app, id, mode)
}

pub fn codex_auth_logout() -> Result<CodexAuthStatus, String> {
    headless::codex_auth_logout()
}

pub fn muse_login_start(app: &AppHandle, id: &str) -> Result<(), String> {
    headless::muse_login_start(app, id)
}

pub fn muse_auth_logout() -> Result<ProviderAccountStatus, String> {
    headless::muse_auth_logout()
}

pub fn mimo_login_start(app: &AppHandle, id: &str) -> Result<(), String> {
    headless::mimo_login_start(app, id)
}

pub fn mimo_auth_logout() -> Result<ProviderAccountStatus, String> {
    headless::mimo_auth_logout()
}

pub fn github_oauth_start(app: &AppHandle, id: &str) -> Result<(), String> {
    headless::github_oauth_start(app, id)
}

pub fn github_cli_logout() -> Result<(), String> {
    headless::github_cli_logout()
}

pub fn oauth_login_status(app: &AppHandle, id: &str) -> Result<AuthSnapshot, String> {
    headless::oauth_login_status(app, id)
}

pub fn oauth_login_cancel(app: &AppHandle, id: &str) {
    headless::oauth_login_cancel(app, id);
}

pub fn subq_key_save(app: &AppHandle, key: &str) -> Result<SubqKeyStatus, String> {
    headless::subq_key_save(app, key)
}

pub fn subq_key_clear(app: &AppHandle) -> Result<SubqKeyStatus, String> {
    headless::subq_key_clear(app)
}

pub fn github_save_pat(app: &AppHandle, token: &str) -> Result<GitHubUserProfile, String> {
    headless::github_save_pat(app, token)
}

pub fn github_clear_pat(app: &AppHandle) -> Result<(), String> {
    headless::github_clear_pat(app)
}

pub fn github_user_profile(app: &AppHandle) -> Result<GitHubUserProfile, String> {
    headless::github_user_profile(app)
}

pub fn github_repo_details(
    app: &AppHandle,
    workspace: &str,
    repo: Option<&str>,
) -> Result<GitHubRepoDetails, String> {
    headless::github_repo_details(app, workspace, repo)
}

pub fn github_repo_pulls(
    app: &AppHandle,
    workspace: &str,
    repo: Option<&str>,
    state_filter: Option<&str>,
) -> Result<Vec<GitHubPullRequest>, String> {
    headless::github_repo_pulls(app, workspace, repo, state_filter)
}

pub fn github_repo_issues(
    app: &AppHandle,
    workspace: &str,
    repo: Option<&str>,
    state_filter: Option<&str>,
) -> Result<Vec<GitHubIssue>, String> {
    headless::github_repo_issues(app, workspace, repo, state_filter)
}

pub fn github_create_issue(
    app: &AppHandle,
    workspace: &str,
    repo: Option<&str>,
    title: &str,
    body: &str,
) -> Result<GitHubIssue, String> {
    headless::github_create_issue(app, workspace, repo, title, body)
}

pub fn github_pr_diff(
    app: &AppHandle,
    workspace: &str,
    repo: Option<&str>,
    number: u64,
) -> Result<String, String> {
    headless::github_pr_diff(app, workspace, repo, number)
}

pub fn github_post_pr_review(
    app: &AppHandle,
    workspace: &str,
    repo: Option<&str>,
    number: u64,
    event: &str,
    body: &str,
) -> Result<String, String> {
    headless::github_post_pr_review(app, workspace, repo, number, event, body)
}

pub use headless::GitWorktree;

pub fn git_list_worktrees(workspace: &str) -> Result<Vec<GitWorktree>, String> {
    headless::git_list_worktrees(workspace)
}

pub fn git_add_worktree(
    workspace: &str,
    target_path: &str,
    branch: &str,
    base_ref: Option<&str>,
    create_branch: bool,
) -> Result<GitWorktree, String> {
    headless::git_add_worktree(workspace, target_path, branch, base_ref, create_branch)
}

pub fn git_remove_worktree(workspace: &str, target_path: &str, force: bool) -> Result<(), String> {
    headless::git_remove_worktree(workspace, target_path, force)
}

pub fn git_prune_worktrees(workspace: &str) -> Result<String, String> {
    headless::git_prune_worktrees(workspace)
}

pub fn git_suggest_worktree_path(workspace: &str, branch: &str) -> String {
    headless::git_suggest_worktree_path(workspace, branch)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TodoItem {
    pub text: String,
    pub status: String,
}

/// What the transcript needs from one agent event.
pub enum Update {
    TurnStart {
        prompt: String,
    },
    AssistantDelta(String),
    Activity(String),
    Reasoning(String),
    ToolStart {
        task_id: String,
        name: String,
        detail: Option<String>,
    },
    ToolInput {
        task_id: String,
        detail: Option<String>,
        input: String,
    },
    ToolDelta {
        task_id: String,
        text: String,
    },
    ToolOutput {
        task_id: String,
        text: String,
    },
    ToolEnd {
        task_id: String,
        failed: bool,
    },
    Usage {
        used_tokens: Option<u64>,
        window_tokens: Option<u64>,
        estimated: bool,
        cached_input_tokens: Option<u64>,
        output_tokens: Option<u64>,
        reasoning_tokens: Option<u64>,
        elapsed_ms: Option<u64>,
    },
    UsageReset,
    RateLimit {
        windows: Vec<LimitWindow>,
    },
    ProviderProgress {
        phase: String,
        attempt: Option<u64>,
        max_attempts: Option<u64>,
        http_status: Option<u64>,
        retry_at_ms: Option<u64>,
    },
    Todos(Vec<TodoItem>),
    QueueState {
        queue: QueueSnapshot,
        running: bool,
    },
    TurnEnd {
        status: String,
        error: Option<String>,
    },
    Notice(String),
    SteerInjected(String),
    Artifact(Box<ArtifactCard>),
}

/// Injects an out-of-band steering message into a running turn.
pub fn steer_session(app: &AppHandle, id: &str, text: String) -> Result<(), String> {
    headless::steer_session(app, id, text)
}

#[allow(dead_code)]
pub fn profile_memory_snapshot(app: &AppHandle) -> ProfileMemorySnapshot {
    headless::profile_memory_snapshot(app)
}

#[allow(dead_code)]
pub fn gateways_snapshot(app: &AppHandle) -> GatewaySnapshot {
    headless::gateways_snapshot(app)
}

#[allow(dead_code)]
pub fn gateways_statuses(app: &AppHandle) -> Vec<GatewayStatus> {
    headless::gateways_statuses(app)
}

#[allow(dead_code)]
pub fn save_gateway(app: &AppHandle, gw: GatewayConfig) -> Result<GatewayConfig, String> {
    headless::save_gateway(app, gw)
}

#[allow(dead_code)]
pub fn delete_gateway(app: &AppHandle, id: &str) -> Result<(), String> {
    headless::delete_gateway(app, id)
}

#[allow(dead_code)]
pub fn save_webhook(app: &AppHandle, route: WebhookRoute) -> Result<WebhookRoute, String> {
    headless::save_webhook(app, route)
}

#[allow(dead_code)]
pub fn delete_webhook(app: &AppHandle, id: &str) -> Result<(), String> {
    headless::delete_webhook(app, id)
}

pub fn profile_memory_apply(
    app: &AppHandle,
    target: ProfileMemoryTarget,
    ops: &[ProfileMemoryOp],
) -> Result<Value, String> {
    headless::profile_memory_apply(app, target, ops)
}

pub fn test_gateway(app: &AppHandle, id: &str, text: &str) -> Result<(), String> {
    headless::test_gateway(app, id, text)
}

pub use headless::{
    EmailAccountSummary, EmailAction, EmailFolder, EmailListPage, EmailSignIn, EmailSummary,
    SendEmailOptions, DEFAULT_MAX_BODY_CHARS,
};

pub fn finish_email_sign_in(
    app: &AppHandle,
    gw: GatewayConfig,
    sign_in: EmailSignIn,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<GatewayConfig, String> {
    headless::finish_email_sign_in(app, gw, sign_in, cancel)
}

pub fn list_email_accounts(app: &AppHandle) -> Vec<EmailAccountSummary> {
    headless::list_email_accounts(app)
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
    headless::list_email_page(
        app,
        gateway_id,
        folder,
        query,
        limit,
        page_token,
        include_body,
    )
}

pub fn read_email_opts(
    app: &AppHandle,
    gateway_id: &str,
    message_id: &str,
    max_body_chars: Option<usize>,
) -> Result<EmailMessage, String> {
    headless::read_email_opts(app, gateway_id, message_id, max_body_chars)
}

pub fn read_email_thread(
    app: &AppHandle,
    gateway_id: &str,
    thread_id: &str,
    max_body_chars: Option<usize>,
) -> Result<Vec<EmailMessage>, String> {
    headless::read_email_thread(app, gateway_id, thread_id, max_body_chars)
}

pub fn modify_email(
    app: &AppHandle,
    gateway_id: &str,
    message_id: &str,
    action: EmailAction,
) -> Result<String, String> {
    headless::modify_email(app, gateway_id, message_id, action)
}

pub fn send_email_opts(
    app: &AppHandle,
    gateway_id: &str,
    opts: &SendEmailOptions,
) -> Result<(String, String), String> {
    headless::send_email_opts(app, gateway_id, opts)
}

#[allow(dead_code)]
pub fn list_email(
    app: &AppHandle,
    gateway_id: &str,
    query: &str,
    limit: usize,
) -> Result<Vec<EmailMessage>, String> {
    headless::list_email(app, gateway_id, query, limit)
}

#[allow(dead_code)]
pub fn read_email(
    app: &AppHandle,
    gateway_id: &str,
    message_id: &str,
) -> Result<EmailMessage, String> {
    headless::read_email(app, gateway_id, message_id)
}

#[allow(dead_code)]
pub fn send_email(
    app: &AppHandle,
    gateway_id: &str,
    to: &str,
    subject: &str,
    body: &str,
) -> Result<String, String> {
    headless::send_email(app, gateway_id, to, subject, body)
}

pub fn routines_snapshot(app: &AppHandle) -> RoutinesSnapshot {
    headless::routines_snapshot(app)
}

pub fn routines_running_ids(app: &AppHandle) -> Vec<String> {
    headless::routines_running_ids(app)
}

pub fn routines_set_enabled(app: &AppHandle, enabled: bool) -> Result<RoutinesSnapshot, String> {
    headless::routines_set_enabled(app, enabled)
}

pub fn save_routine(app: &AppHandle, routine: Routine) -> Result<Routine, String> {
    headless::save_routine(app, routine)
}

pub fn toggle_routine(
    app: &AppHandle,
    id: &str,
    enabled: bool,
) -> Result<RoutinesSnapshot, String> {
    headless::toggle_routine(app, id, enabled)
}

pub fn delete_routine(app: &AppHandle, id: &str) -> Result<RoutinesSnapshot, String> {
    headless::delete_routine(app, id)
}

pub fn run_routine_now(app: &AppHandle, id: &str) -> Result<Value, String> {
    headless::run_routine_now(app, id)
}

pub fn stop_routine(app: &AppHandle, id: &str) -> Result<Value, String> {
    headless::stop_routine(app, id)
}

pub fn market_catalog(app: &AppHandle) -> Vec<MarketItem> {
    headless::market_catalog(app)
}

pub fn market_install(app: &AppHandle, item_id: &str, workspace: &str) -> Result<Value, String> {
    headless::market_install(app, item_id, workspace)
}

pub fn self_improve_snapshot(app: &AppHandle) -> SelfImproveSnapshot {
    headless::self_improve_snapshot(app)
}

pub fn self_improve_update_config(
    app: &AppHandle,
    config: SelfImproveConfig,
) -> SelfImproveSnapshot {
    headless::self_improve_update_config(app, config)
}

pub fn self_improve_reflect_now(
    app: &AppHandle,
    session_id: String,
    workspace: String,
    provider: Provider,
    model: Option<String>,
    excerpt: String,
) -> Result<Value, String> {
    headless::self_improve_reflect_now(app, session_id, workspace, provider, model, excerpt)
}

pub fn gojo_doctor(app: &AppHandle, workspace: &str) -> GojoDoctorReport {
    headless::gojo_doctor(app, workspace)
}

pub fn gojo_pull(app: &AppHandle, workspace: &str) -> Result<Value, String> {
    headless::gojo_pull(app, workspace)
}

pub fn gojo_push(
    app: &AppHandle,
    workspace: &str,
    dry_run: bool,
    create_missing: bool,
) -> Result<Value, String> {
    headless::gojo_push(app, workspace, dry_run, create_missing)
}

pub fn gojo_inspect_tree(app: &AppHandle) -> Result<Value, String> {
    headless::gojo_inspect_tree(app)
}

pub fn gojo_inspect_tree_opts(app: &AppHandle, scripts_only: bool) -> Result<Value, String> {
    headless::gojo_inspect_tree_opts(app, scripts_only)
}

pub fn gojo_execute_luau(app: &AppHandle, code: &str) -> Result<Value, String> {
    headless::gojo_execute_luau(app, code)
}

pub fn gojo_restore(app: &AppHandle, workspace: &str, snapshot_id: &str) -> Result<Value, String> {
    headless::gojo_restore(app, workspace, snapshot_id)
}

pub fn gojo_install_plugin() -> Result<String, String> {
    headless::gojo_install_plugin()
}

pub fn gojo_inspect_instance(app: &AppHandle, path: &str) -> Result<Value, String> {
    headless::gojo_inspect_instance(app, path)
}

pub fn gojo_pull_single_script(
    app: &AppHandle,
    workspace: &str,
    path: &str,
) -> Result<Value, String> {
    headless::gojo_pull_single_script(app, workspace, path)
}

pub fn gojo_push_single_file(
    app: &AppHandle,
    workspace: &str,
    file_path: &str,
    create_missing: bool,
) -> Result<Value, String> {
    headless::gojo_push_single_file(app, workspace, file_path, create_missing)
}

pub fn gojo_snapshot(app: &AppHandle, workspace: &str, label: &str) -> Result<Value, String> {
    headless::gojo_snapshot(app, workspace, label)
}

pub fn gojo_playtest(app: &AppHandle, action: &str) -> Result<Value, String> {
    headless::gojo_playtest(app, action)
}

pub fn gojo_read_output(app: &AppHandle, max_lines: usize) -> Result<Value, String> {
    headless::gojo_read_output(app, max_lines)
}

pub fn gojo_plugin_installed() -> bool {
    headless::gojo_plugin_installed()
}

pub fn forge_doctor(workspace: &str) -> ForgeDoctorReport {
    headless::forge_doctor(workspace)
}

pub fn beads_snapshot(workspace: &str) -> Result<Value, String> {
    headless::beads_snapshot(workspace)
}

pub fn beads_init(workspace: &str, prefix: Option<&str>) -> Result<Value, String> {
    headless::beads_init(workspace, prefix)
}

pub fn beads_create(
    workspace: &str,
    title: &str,
    kind: &str,
    priority: u8,
    description: &str,
) -> Result<Value, String> {
    headless::beads_create(workspace, title, kind, priority, description)
}

pub fn beads_claim(workspace: &str, id: &str, agent: &str) -> Result<Value, String> {
    headless::beads_claim(workspace, id, agent)
}

pub fn beads_close(
    workspace: &str,
    id: &str,
    summary: Option<&str>,
    burn: bool,
) -> Result<Value, String> {
    headless::beads_close(workspace, id, summary, burn)
}

pub fn beads_reopen(workspace: &str, id: &str) -> Result<Value, String> {
    headless::beads_reopen(workspace, id)
}

pub fn beads_pour_molecule(workspace: &str, template: &str, title: &str) -> Result<Value, String> {
    headless::beads_pour_molecule(workspace, template, title)
}

pub fn beads_remember(workspace: &str, key: &str, fact: &str) -> Result<Value, String> {
    headless::beads_remember(workspace, key, fact)
}

pub fn beads_sync(workspace: &str) -> Result<Value, String> {
    headless::beads_sync(workspace)
}

pub fn beads_compact(workspace: &str) -> Result<Value, String> {
    headless::beads_compact(workspace)
}

pub fn beads_pin_hook(
    workspace: &str,
    agent: &str,
    bead_id: &str,
    role: Option<&str>,
    handoff_note: Option<&str>,
) -> Result<Value, String> {
    headless::beads_pin_hook(workspace, agent, bead_id, role, handoff_note)
}

pub fn beads_clear_hook(workspace: &str, agent: &str) -> Result<Value, String> {
    headless::beads_clear_hook(workspace, agent)
}

pub fn beads_canonical_agent_id(provider: Provider, bot_name: Option<&str>) -> String {
    velum_code_lib::beads::canonical_agent_id(provider, bot_name)
}

pub fn beads_assign(
    workspace: &str,
    bead_id: &str,
    assignee: Option<&str>,
) -> Result<Value, String> {
    headless::beads_assign(workspace, bead_id, assignee)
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
) -> Result<Value, String> {
    headless::beads_handoff(
        app,
        workspace,
        id,
        from_agent,
        to_agent,
        to_role,
        handoff_note,
        reason,
        pin_target,
        send_mail,
    )
}

pub fn beads_release(
    app: &AppHandle,
    workspace: &str,
    id: &str,
    agent: &str,
) -> Result<Value, String> {
    headless::beads_release(app, workspace, id, agent)
}

pub fn beads_escalate(
    app: &AppHandle,
    workspace: &str,
    id: &str,
    from_agent: Option<&str>,
    note: &str,
) -> Result<Value, String> {
    headless::beads_escalate(app, workspace, id, from_agent, note)
}

pub fn beads_ack_mail(app: &AppHandle, workspace: &str, mail_id: &str) -> Result<Value, String> {
    headless::beads_ack_mail(app, workspace, mail_id)
}

#[allow(dead_code)]
pub fn beads_send_mail(
    app: &AppHandle,
    workspace: &str,
    from: &str,
    to: &str,
    subject: &str,
    body: &str,
    bead_id: Option<&str>,
) -> Result<Value, String> {
    headless::beads_send_mail(app, workspace, from, to, subject, body, bead_id)
}

#[allow(dead_code)]
pub fn beads_add_note(
    app: &AppHandle,
    workspace: &str,
    id: &str,
    note: &str,
) -> Result<Value, String> {
    headless::beads_add_note(app, workspace, id, note)
}

pub use headless::{
    BeadsEnforcementMode, BeadsPolicySnapshot, BeadsTriadConfig, ConvoyRunView, ConvoyStartRequest,
    ConvoyWorkerView, DagWaveView,
};

pub fn beads_policy_snapshot(app: &AppHandle) -> BeadsPolicySnapshot {
    headless::beads_policy_snapshot(app)
}

pub fn beads_policy_save(app: &AppHandle, cfg: BeadsTriadConfig) -> BeadsPolicySnapshot {
    headless::beads_policy_save(app, cfg)
}

pub use headless::beads_convoy_enqueue;

pub fn beads_convoy_start(
    app: &AppHandle,
    req: ConvoyStartRequest,
) -> Result<ConvoyRunView, String> {
    headless::beads_convoy_start(app, req)
}

pub fn beads_convoy_dispatch(
    app: &AppHandle,
    req: ConvoyStartRequest,
    bead_ids: Vec<String>,
) -> Result<ConvoyRunView, String> {
    headless::beads_convoy_dispatch(app, req, bead_ids)
}

pub fn beads_convoy_set_parallel(
    app: &AppHandle,
    workspace: &str,
    max_parallel: usize,
) -> Result<ConvoyRunView, String> {
    headless::beads_convoy_set_parallel(app, workspace, max_parallel)
}

pub fn beads_convoy_pause(app: &AppHandle, workspace: &str) -> Result<ConvoyRunView, String> {
    headless::beads_convoy_pause(app, workspace)
}

pub fn beads_convoy_resume(app: &AppHandle, workspace: &str) -> Result<ConvoyRunView, String> {
    headless::beads_convoy_resume(app, workspace)
}

pub fn beads_convoy_stop(app: &AppHandle, workspace: &str) -> Result<ConvoyRunView, String> {
    headless::beads_convoy_stop(app, workspace)
}

pub fn beads_convoy_status(app: &AppHandle, workspace: &str) -> Option<ConvoyRunView> {
    headless::beads_convoy_status(app, workspace)
}

pub fn beads_dag_waves(
    app: &AppHandle,
    workspace: &str,
    convoy_id: Option<&str>,
) -> Result<Vec<DagWaveView>, String> {
    headless::beads_dag_waves_with_app(app, workspace, convoy_id)
}

/// Decodes an `agent-event` payload into its session id and update.
/// Events the shell doesn't render yet return `None`.
pub fn decode(payload: &str) -> Option<(String, Update)> {
    let value: Value = serde_json::from_str(payload).ok()?;
    let id = value.get("id")?.as_str()?.to_owned();
    let event = value.get("event")?;
    let text = |key: &str| event.get(key).and_then(Value::as_str).map(str::to_owned);
    let update = match event.get("kind")?.as_str()? {
        "turn_start" => Update::TurnStart {
            prompt: text("prompt")?,
        },
        "steer_injected" => Update::SteerInjected(text("text")?),
        "artifact" => {
            let card: ArtifactCard = serde_json::from_value(event.get("card")?.clone()).ok()?;
            Update::Artifact(Box::new(card))
        }
        "assistant_delta" => Update::AssistantDelta(text("text")?),
        "activity" => Update::Activity(text("text")?),
        "reasoning" => Update::Reasoning(text("text").unwrap_or_default()),
        "tool_start" => Update::ToolStart {
            task_id: text("task_id")?,
            name: text("name")?,
            detail: text("detail"),
        },
        "tool_input" => {
            let formatted = event
                .get("input")
                .and_then(|v| {
                    if v.is_null() {
                        None
                    } else {
                        serde_json::to_string_pretty(v).ok()
                    }
                })
                .unwrap_or_default();
            Update::ToolInput {
                task_id: text("task_id")?,
                detail: text("detail"),
                input: formatted,
            }
        }
        "tool_delta" => Update::ToolDelta {
            task_id: text("task_id")?,
            text: text("text")?,
        },
        "tool_result" => Update::ToolOutput {
            task_id: text("task_id")?,
            text: text("text")?,
        },
        "tool_end" => Update::ToolEnd {
            task_id: text("task_id")?,
            failed: matches!(
                text("status").as_deref(),
                Some("failed" | "blocked" | "cancelled")
            ),
        },
        "usage" => {
            let ctx = event.get("context").filter(|v| v.is_object());
            let turn = event.get("turn").filter(|v| v.is_object());
            let used_tokens = ctx
                .and_then(|c| c.get("used_tokens"))
                .and_then(Value::as_u64);
            let window_tokens = ctx
                .and_then(|c| c.get("window_tokens"))
                .and_then(Value::as_u64);
            let estimated = ctx
                .and_then(|c| c.get("estimated"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let cached_input_tokens = turn
                .and_then(|t| t.get("cached_input_tokens"))
                .and_then(Value::as_u64);
            let output_tokens = turn
                .and_then(|t| t.get("output_tokens"))
                .and_then(Value::as_u64);
            let reasoning_tokens = turn
                .and_then(|t| t.get("reasoning_output_tokens"))
                .and_then(Value::as_u64);
            let elapsed_ms = turn
                .and_then(|t| t.get("elapsed_ms"))
                .and_then(Value::as_u64);
            if used_tokens.is_none()
                && output_tokens.is_none()
                && reasoning_tokens.is_none()
                && elapsed_ms.is_none()
            {
                return None;
            }
            Update::Usage {
                used_tokens,
                window_tokens,
                estimated,
                cached_input_tokens,
                output_tokens,
                reasoning_tokens,
                elapsed_ms,
            }
        }
        "usage_reset" => Update::UsageReset,
        "rate_limit" => {
            let windows: Vec<LimitWindow> = event
                .get("windows")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            Update::RateLimit { windows }
        }
        "provider_progress" => {
            let progress = event.get("progress")?;
            let phase = progress.get("phase")?.as_str()?.to_owned();
            Update::ProviderProgress {
                phase,
                attempt: progress.get("attempt").and_then(Value::as_u64),
                max_attempts: progress.get("max_attempts").and_then(Value::as_u64),
                http_status: progress.get("http_status").and_then(Value::as_u64),
                retry_at_ms: progress.get("retry_at_ms").and_then(Value::as_u64),
            }
        }
        "todos" => {
            let items = event
                .get("items")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| {
                            Some(TodoItem {
                                text: item.get("text")?.as_str()?.to_owned(),
                                status: item
                                    .get("status")
                                    .and_then(Value::as_str)
                                    .unwrap_or("pending")
                                    .to_owned(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            Update::Todos(items)
        }
        "queue_state" => {
            let queue = event
                .get("queue")
                .and_then(|q| serde_json::from_value::<QueueSnapshot>(q.clone()).ok())
                .unwrap_or_else(|| {
                    let items = event
                        .get("queue")
                        .and_then(|q| q.get("items"))
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|item| {
                                    Some(QueueMessage {
                                        id: item.get("id")?.as_str()?.to_owned(),
                                        prompt: item
                                            .get("prompt")
                                            .and_then(Value::as_str)
                                            .unwrap_or_default()
                                            .to_owned(),
                                        yolo: item
                                            .get("yolo")
                                            .and_then(Value::as_bool)
                                            .unwrap_or(false),
                                        remote: item
                                            .get("remote")
                                            .and_then(Value::as_bool)
                                            .unwrap_or(false),
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let paused = event
                        .get("queue")
                        .and_then(|q| q.get("paused"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let reason = event
                        .get("queue")
                        .and_then(|q| q.get("reason"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    QueueSnapshot {
                        items,
                        paused,
                        reason,
                    }
                });
            let running = event
                .get("running")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Update::QueueState { queue, running }
        }
        "turn_end" => {
            // completed | cancelled | failed; a stop is not an error.
            let status = text("status").unwrap_or_else(|| "completed".into());
            let failed = status == "failed";
            Update::TurnEnd {
                status,
                error: failed.then(|| {
                    text("reason")
                        .or_else(|| text("text"))
                        .map(|reason| collapse_repeat(&reason).to_owned())
                        .unwrap_or_else(|| "The turn failed.".into())
                }),
            }
        }
        "notice" => Update::Notice(text("text")?),
        _ => return None,
    };
    Some((id, update))
}

/// Decodes an `agent-interactions` payload into its session and snapshot.
pub fn decode_interactions(payload: &str) -> Option<(String, Snapshot)> {
    let value: Value = serde_json::from_str(payload).ok()?;
    let id = value.get("id")?.as_str()?.to_owned();
    let snapshot = serde_json::from_value(value.get("snapshot")?.clone()).ok()?;
    Some((id, snapshot))
}

/// Runners wrap an error as "message: cause", which repeats the text when
/// both are the same error ("X [request_id=1]: X [request_id=1]").
fn collapse_repeat(reason: &str) -> &str {
    let reason = reason.trim();
    reason
        .match_indices(": ")
        .map(|(at, _)| (&reason[..at], &reason[at + 2..]))
        .find(|(head, tail)| head.trim() == tail.trim())
        .map_or(reason, |(head, _)| head.trim())
}

#[cfg(test)]
mod tests {
    use super::{collapse_repeat, decode, Update};

    #[test]
    fn repeated_error_reasons_collapse() {
        let once = "model `m` does not exist [request_id=1]";
        assert_eq!(collapse_repeat(&format!("{once}: {once}")), once);
        // Different message and cause stay as they are.
        let pair = "Request failed: connection reset";
        assert_eq!(collapse_repeat(pair), pair);
        assert_eq!(collapse_repeat("plain"), "plain");
    }

    #[test]
    fn decodes_reasoning_usage_todos_and_queue_events() {
        let (_, r) = decode(r#"{"id":"s1","event":{"kind":"reasoning","text":"checking files"}}"#)
            .expect("reasoning");
        assert!(matches!(r, Update::Reasoning(t) if t == "checking files"));

        let (_, u) = decode(
            r#"{"id":"s1","event":{"kind":"usage","context":{"used_tokens":12500,"window_tokens":200000,"estimated":true,"measured_at":1},"turn":{"cached_input_tokens":4000,"output_tokens":420,"reasoning_output_tokens":110,"elapsed_ms":3500}}}"#,
        )
        .expect("usage");
        assert!(matches!(
            u,
            Update::Usage {
                used_tokens: Some(12500),
                window_tokens: Some(200000),
                estimated: true,
                cached_input_tokens: Some(4000),
                output_tokens: Some(420),
                reasoning_tokens: Some(110),
                elapsed_ms: Some(3500),
            }
        ));

        let (_, pp) = decode(
            r#"{"id":"s1","event":{"kind":"provider_progress","progress":{"phase":"retrying","checked_at_ms":1000,"attempt":2,"max_attempts":10,"http_status":429,"retry_at_ms":6000}}}"#,
        )
        .expect("provider_progress");
        assert!(matches!(
            pp,
            Update::ProviderProgress {
                ref phase,
                attempt: Some(2),
                max_attempts: Some(10),
                http_status: Some(429),
                retry_at_ms: Some(6000),
            } if phase == "retrying"
        ));

        let (_, t) = decode(
            r#"{"id":"s1","event":{"kind":"todos","items":[{"text":"Audit UI","status":"completed"},{"text":"Ship fix","status":"in_progress"}]}}"#,
        )
        .expect("todos");
        match t {
            Update::Todos(items) => {
                assert_eq!(items.len(), 2);
                assert_eq!(items[0].status, "completed");
                assert_eq!(items[1].text, "Ship fix");
            }
            _ => panic!("expected Todos"),
        }

        let (_, q) = decode(
            r#"{"id":"s1","event":{"kind":"queue_state","queue":{"items":[{"id":"1","prompt":"Follow up","yolo":false,"remote":false}],"paused":true,"reason":"Waiting"},"running":true}}"#,
        )
        .expect("queue_state");
        match q {
            Update::QueueState { queue, running } => {
                assert!(running);
                assert!(queue.paused);
                assert_eq!(queue.reason.as_deref(), Some("Waiting"));
                assert_eq!(queue.items.len(), 1);
                assert_eq!(queue.items[0].prompt, "Follow up");
            }
            _ => panic!("expected QueueState"),
        }

        let (_, rl) = decode(
            r#"{"id":"s1","event":{"kind":"rate_limit","windows":[{"name":"5h","utilization":0.87,"resets_at":1700000000}]}}"#,
        )
        .expect("rate_limit");
        match rl {
            Update::RateLimit { windows } => {
                assert_eq!(windows.len(), 1);
                assert_eq!(windows[0].name, "5h");
                assert_eq!(windows[0].utilization, Some(0.87));
            }
            _ => panic!("expected RateLimit"),
        }
    }

    #[test]
    fn decodes_steer_and_artifact_events() {
        let (_, st) = decode(
            r#"{"id":"s1","event":{"kind":"steer_injected","text":"Focus on backend tests"}}"#,
        )
        .expect("steer");
        assert!(matches!(st, Update::SteerInjected(ref t) if t == "Focus on backend tests"));

        let (_, art) = decode(
            r#"{"id":"s1","event":{"kind":"artifact","card":{"id":"art_1","title":"Build Check","body":"All green","metrics":[{"label":"Tests","value":"85/85","tone":"good"}],"actions":[{"label":"Re-run","send_prompt":"Run cargo test"}]}}}"#,
        )
        .expect("artifact");
        match art {
            Update::Artifact(card) => {
                assert_eq!(card.title, "Build Check");
                assert_eq!(card.metrics.len(), 1);
                assert_eq!(
                    card.actions[0].send_prompt.as_deref(),
                    Some("Run cargo test")
                );
            }
            _ => panic!("expected Artifact"),
        }
    }
}
