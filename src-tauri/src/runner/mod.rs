//! One provider process per turn, bound to its tab and workspace.
//! Provider streams share one event vocabulary for desktop, phone and notifications.
//! Resume IDs come from the selected CLI; stderr is drained concurrently.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex,
};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::child_process::{self, SharedChild};
use crate::events::AgentEvent;
use crate::provider_events::Stream;
use crate::provider_models::RunOptions;
use crate::providers::{self, Provider};
use crate::pty::home_dir;

/// Last stderr lines retained for failure diagnosis.
const STDERR_TAIL_LINES: usize = 30;

pub struct AgentSession {
    measurement_clock: Mutex<Option<std::time::Instant>>,
    measurement: Mutex<Option<Arc<Mutex<crate::tool_bridge::Measurement>>>>,
    tool_scope: Mutex<Option<std::sync::Weak<crate::tool_bridge::Scope>>>,
    interactions: Mutex<Option<Arc<crate::interactions::Broker>>>,
    registration: u64,
    access: Mutex<AccessState>,
    bot_id: Option<String>,
    bot_identity: Mutex<Option<crate::bots::Identity>>,
    task_id: Option<String>,
    shared_memory: Mutex<crate::memory::Session>,
    tab_id: String,
    session_id: Mutex<String>,
    provider: Provider,
    options: Mutex<RunOptions>,
    skill_ids: Mutex<Vec<String>>,
    memory: Mutex<crate::memory::Session>,
    context_pack: Mutex<crate::context_pack::PackSession>,
    workspace: std::path::PathBuf,
    child: Mutex<Option<Arc<SharedChild>>>,
    running: Mutex<bool>,
    queue: Mutex<crate::message_queue::Snapshot>,
    prompt: Mutex<Option<std::path::PathBuf>>,
}

struct AccessState {
    fresh_session_pending: bool,
    requested: bool,
    applied: Option<bool>,
    revision: u64,
    host: Option<crate::workspace_access::Report>,
    agent: crate::workspace_access::Report,
    restrictions: serde_json::Value,
}

/// If staging or launching fails, publish untested evidence and cleanup results
/// instead of leaving the diagnostics panel stuck on a running probe.
struct PendingProbe {
    probe: Option<crate::workspace_access::Probe>,
    session: Arc<AgentSession>,
}
impl Drop for PendingProbe {
    fn drop(&mut self) {
        if let Some(probe) = self.probe.as_mut() {
            self.session
                .access
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .agent = probe.finish();
        }
    }
}
impl AccessState {
    fn new(workspace: &std::path::Path, provider: Provider, applied: Option<bool>) -> Self {
        Self {
            fresh_session_pending: false,
            requested: false,
            applied,
            revision: 0,
            host: None,
            agent: crate::workspace_access::Report::untested(
                workspace,
                format!("{} agent tools", provider.label()),
                false,
                0,
            ),
            restrictions: serde_json::json!({"status":"untested","detail":"No effective provider metadata observed in this process."}),
        }
    }
    fn change(&mut self, yolo: bool, has_resume: bool) -> bool {
        let reset = self.requested != yolo
            || self.applied.is_some_and(|mode| mode != yolo)
            || (has_resume && self.applied.is_none() && !self.fresh_session_pending);
        if reset {
            self.revision += 1;
            self.agent.invalidate(self.revision, yolo);
            self.host = None;
            self.restrictions = serde_json::json!({"status":"untested","detail":"Permission mode changed; a new provider session is required."});
            self.applied = None;
            self.fresh_session_pending = true;
        }
        self.requested = yolo;
        reset
    }
    fn value(&self, sanitized: bool) -> serde_json::Value {
        let report = |r: &crate::workspace_access::Report| {
            if sanitized {
                crate::workspace_access::sanitized(r)
            } else {
                serde_json::to_value(r).unwrap_or(serde_json::Value::Null)
            }
        };
        serde_json::json!({"host":self.host.as_ref().map(report),"agent":report(&self.agent),
            "permissions":{"requested_mode":crate::workspace_access::mode(self.requested),"launched_mode":self.applied.map(crate::workspace_access::mode),"revision":self.revision,"effective":self.restrictions,
            "session_transition":"Mode changes start a fresh provider conversation. The visible transcript remains; previous provider context is not replayed."}})
    }
    fn observe_session(&mut self, previous: &str, current: &str) -> bool {
        if previous.is_empty() || previous == current {
            return false;
        }
        self.revision += 1;
        self.agent.invalidate(self.revision, self.requested);
        self.host = None;
        self.restrictions = serde_json::json!({"status":"untested","detail":"Provider session changed; earlier access evidence was invalidated."});
        true
    }
}

#[derive(Default)]
pub struct AgentState {
    sessions: Mutex<HashMap<String, Arc<AgentSession>>>,
    terminal_leases: Arc<Mutex<HashMap<String, (String, std::path::PathBuf)>>>,
    next_registration: AtomicU64,
    updating: AtomicBool,
    startup_pending: AtomicBool,
}

pub struct TerminalContinuation {
    pub provider: Provider,
    pub options: RunOptions,
    pub workspace: std::path::PathBuf,
    pub session_id: String,
    pub lease: TerminalLease,
}
pub struct TerminalLease {
    pub tab_id: String,
    key: String,
    leases: Arc<Mutex<HashMap<String, (String, std::path::PathBuf)>>>,
}
impl Drop for TerminalLease {
    fn drop(&mut self) {
        if let Ok(mut leases) = self.leases.lock() {
            leases.remove(&self.key);
        }
    }
}

impl AgentSession {
    fn stop(&self) {
        if let Some(broker) = self.interactions.lock().ok().and_then(|b| b.clone()) {
            broker.close("This turn was stopped. Its requests can no longer be answered.");
        }
        if let Some(scope) = self
            .tool_scope
            .lock()
            .ok()
            .and_then(|s| s.as_ref().and_then(std::sync::Weak::upgrade))
        {
            scope.revoked.store(true, Ordering::Relaxed);
        }
        let child = self.child.lock().ok().and_then(|mut child| child.take());
        let prompt = self.prompt.lock().ok().and_then(|mut file| file.take());
        if let Some(child) = child {
            child.stop();
        }
        // App exit may end reader threads before their guards can drop.
        if let Some(file) = prompt {
            drop(StagedPrompt(file));
        }
    }
}

impl AgentState {
    pub fn reserve_terminal(
        &self,
        app: &AppHandle,
        tab: &str,
    ) -> Result<TerminalContinuation, String> {
        let sessions = self
            .sessions
            .lock()
            .map_err(|_| "Agent state unavailable.")?;
        if self.work_blocked() {
            return Err("Velum is not ready to start a terminal.".into());
        }
        let session = sessions
            .values()
            .filter(|s| s.tab_id == tab)
            .max_by_key(|s| s.registration)
            .ok_or("Open the saved chat before continuing in terminal.")?;
        if !matches!(
            session.provider,
            Provider::Muse | Provider::Claude | Provider::Antigravity | Provider::Bonsai
        ) {
            return Err("Terminal continuation is unavailable for this provider.".into());
        }
        if *session
            .running
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            || session
                .child
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .is_some()
        {
            return Err(
                "Stop the headless turn and wait for it to finish before continuing in terminal."
                    .into(),
            );
        }
        if !session
            .queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .items
            .is_empty()
        {
            return Err("Finish or clear queued messages before continuing in terminal.".into());
        }
        if sessions.iter().any(|(id, other)| {
            *other
                .running
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                && other.workspace == session.workspace
                && app.state::<crate::automation::Store>().managed(id)
        }) {
            return Err(
                "Wait for scheduled work in this project before opening a continued terminal."
                    .into(),
            );
        }
        let session_id = session
            .session_id
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        uuid::Uuid::parse_str(&session_id)
            .map_err(|_| "This conversation has no saved provider session yet.")?;
        let key = format!("{}:{session_id}", session.provider.command());
        let mut leases = self
            .terminal_leases
            .lock()
            .map_err(|_| "Terminal ownership unavailable.")?;
        if leases.contains_key(&key) || leases.values().any(|(owner, _)| owner == tab) {
            return Err("This conversation is already open in a terminal.".into());
        }
        leases.insert(key.clone(), (tab.into(), session.workspace.clone()));
        let options = session
            .options
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        Ok(TerminalContinuation {
            provider: session.provider,
            options,
            workspace: session.workspace.clone(),
            session_id,
            lease: TerminalLease {
                tab_id: tab.into(),
                key,
                leases: self.terminal_leases.clone(),
            },
        })
    }

    fn terminal_owns(&self, session: &AgentSession) -> bool {
        let key = format!(
            "{}:{}",
            session.provider.command(),
            session
                .session_id
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        );
        self.terminal_leases
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .any(|(id, (tab, _))| id == &key || tab == &session.tab_id)
    }
    pub fn set_startup_pending(&self, pending: bool) {
        self.startup_pending.store(pending, Ordering::SeqCst);
    }

    pub fn startup_pending(&self) -> bool {
        self.startup_pending.load(Ordering::SeqCst)
    }

    pub fn work_blocked(&self) -> bool {
        self.startup_pending() || self.updating.load(Ordering::SeqCst)
    }

    /// Registration and update admission share the sessions lock. A queued,
    /// remote, or scheduled send cannot slip between the idle check and restart.
    pub fn begin_update(&self) -> Result<(), String> {
        let sessions = self
            .sessions
            .lock()
            .map_err(|_| "Agent state unavailable.")?;
        if !self
            .terminal_leases
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_empty()
        {
            return Err(
                "Close continued terminal conversations before restarting to update.".into(),
            );
        }
        for session in sessions.values() {
            let running = *session
                .running
                .lock()
                .map_err(|_| "Agent state unavailable.")?;
            let queue = session
                .queue
                .lock()
                .map_err(|_| "Message queue unavailable.")?;
            if running || (!queue.paused && !queue.items.is_empty()) {
                return Err("Finish or stop running conversations and pause pending queues before restarting to update.".into());
            }
        }
        self.updating.store(true, Ordering::SeqCst);
        Ok(())
    }

    pub fn cancel_update(&self) {
        self.updating.store(false, Ordering::SeqCst);
    }

    pub fn measurement(&self, id: &str, workspace: &std::path::Path) -> Option<serde_json::Value> {
        let session = self.sessions.lock().ok()?.get(id)?.clone();
        if std::fs::canonicalize(&session.workspace).ok()?
            != std::fs::canonicalize(workspace).ok()?
        {
            return None;
        }
        let measurement = session.measurement.lock().ok()?.clone()?;
        let mut measurement = measurement.lock().ok()?.clone();
        if !measurement.finished {
            if let Some(clock) = session.measurement_clock.lock().ok()?.as_ref() {
                measurement.elapsed_ms = clock.elapsed().as_millis().min(u64::MAX as u128) as u64;
            }
        }
        let value = measurement.value().ok()?;
        Some(value)
    }
    pub fn record_host(
        &self,
        id: &str,
        workspace: &std::path::Path,
        report: crate::workspace_access::Report,
    ) {
        if let Some(session) = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(id)
        {
            if session.workspace == workspace {
                session
                    .access
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .host = Some(report);
            }
        }
    }
    pub fn access(
        &self,
        id: &str,
        workspace: &std::path::Path,
        sanitized: bool,
    ) -> Option<serde_json::Value> {
        let session = self.sessions.lock().ok()?.get(id)?.clone();
        if std::fs::canonicalize(&session.workspace).ok()?
            != std::fs::canonicalize(workspace).ok()?
        {
            return None;
        }
        let value = session.access.lock().ok()?.value(sanitized);
        Some(value)
    }
    /// Provider and requested permission mode for a session bound to this
    /// workspace. Diagnostics guidance must reflect the actual session, never
    /// a hardcoded provider or mode.
    pub fn session_context(
        &self,
        id: &str,
        workspace: &std::path::Path,
    ) -> Option<(Provider, bool)> {
        let session = self.sessions.lock().ok()?.get(id)?.clone();
        if std::fs::canonicalize(&session.workspace).ok()?
            != std::fs::canonicalize(workspace).ok()?
        {
            return None;
        }
        let requested = session.access.lock().ok()?.requested;
        Some((session.provider, requested))
    }
    pub fn stop_id(&self, id: &str) {
        let session = self.sessions.lock().ok().and_then(|s| s.get(id).cloned());
        if let Some(s) = session {
            s.stop();
        }
    }
    /// True when the session is registered and its provider process is not
    /// currently executing (e.g., finishing `bot_actions::apply` before
    /// `automation::finish`, or between `agent_new` and `agent_send`).
    pub fn session_finishing(&self, id: &str) -> bool {
        let session = self.sessions.lock().ok().and_then(|s| s.get(id).cloned());
        session.is_some_and(|s| {
            !*s.running
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        })
    }
    pub fn review_wait(&self, id: &str) -> (bool, u64) {
        let session = self
            .sessions
            .lock()
            .ok()
            .and_then(|sessions| sessions.get(id).cloned());
        let broker = session.and_then(|session| {
            session
                .interactions
                .lock()
                .ok()
                .and_then(|value| value.clone())
        });
        broker
            .map(|broker| (broker.waiting(), broker.waited_seconds()))
            .unwrap_or_default()
    }
    pub fn workspace_busy(&self, workspace: &str) -> bool {
        let workspace = std::fs::canonicalize(workspace).ok();
        let busy = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .any(|s| {
                *s.running
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    && std::fs::canonicalize(&s.workspace).ok() == workspace
            });
        busy || self
            .terminal_leases
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .any(|(_, path)| std::fs::canonicalize(path).ok() == workspace)
    }
    pub fn shutdown(&self) {
        if let Ok(mut sessions) = self.sessions.lock() {
            for (_, session) in sessions.drain() {
                session.stop();
            }
        }
    }
}

#[derive(serde::Serialize, Clone)]
pub struct NewInfo {
    pub live: Option<LiveInfo>,
    pub bot: Option<crate::bots::Identity>,
    pub id: String,
    pub session_id: String,
    pub skill_ids: Vec<String>,
    pub workspace: String,
    pub workspace_notice: Option<String>,
    pub restored: Vec<AgentEvent>,
    pub truncated: bool,
}

#[derive(serde::Serialize, Clone)]
pub struct LiveInfo {
    revision: u64,
    running: bool,
    yolo: bool,
    terminal: bool,
    skill_ids: Vec<String>,
    queue: crate::message_queue::Snapshot,
}

#[derive(serde::Serialize, Clone)]
pub struct TurnInfo {
    pub id: String,
    pub turn_id: String,
    pub queued: bool,
}

fn emit(app: &AppHandle, id: &str, event: AgentEvent) {
    let seq = app
        .state::<crate::session_log::SessionLog>()
        .record(id, &event);
    app.state::<crate::history::HistoryState>().mark(id);
    crate::remote::changed(app);
    // Emit failures mean the window is gone; nothing left to report to.
    let _ = app.emit(
        "agent-event",
        serde_json::json!({ "id": id, "seq":seq, "event": event }),
    );
}

fn publish_interactions(app: &AppHandle, id: &str, broker: &crate::interactions::Broker) {
    let snapshot = broker.snapshot();
    app.state::<crate::session_log::SessionLog>()
        .interactions_changed(id, broker.waiting());
    let _ = app.emit(
        "agent-interactions",
        serde_json::json!({"id":id,"snapshot":snapshot}),
    );
    crate::remote::changed(app);
}

pub fn interactions_snapshot(
    app: &AppHandle,
    id: &str,
) -> Result<crate::interactions::Snapshot, String> {
    let state = app.state::<AgentState>();
    let session = state
        .sessions
        .lock()
        .map_err(|_| "Agent state unavailable.")?
        .get(id)
        .cloned()
        .ok_or("Conversation is unavailable.")?;
    let broker = session
        .interactions
        .lock()
        .map_err(|_| "Approval state unavailable.")?
        .clone();
    Ok(broker.map(|b| b.snapshot()).unwrap_or_default())
}

pub fn respond_interaction(
    app: &AppHandle,
    id: &str,
    decision: crate::interactions::Decision,
    source: &str,
) -> Result<crate::interactions::Snapshot, String> {
    let state = app.state::<AgentState>();
    // Share the admission lock with Stop/replacement. The adapter checks the
    // turn generation again immediately before writing the provider command.
    let sessions = state
        .sessions
        .lock()
        .map_err(|_| "Agent state unavailable.")?;
    let session = sessions.get(id).ok_or("Conversation is unavailable.")?;
    let broker = session
        .interactions
        .lock()
        .map_err(|_| "Approval state unavailable.")?
        .clone()
        .ok_or("This turn has no interactive requests.")?;
    let snapshot = broker.respond(decision, source)?;
    publish_interactions(app, id, &broker);
    Ok(snapshot)
}

#[tauri::command]
pub fn agent_interactions(
    app: AppHandle,
    id: String,
) -> Result<crate::interactions::Snapshot, String> {
    interactions_snapshot(&app, &id)
}

#[tauri::command]
pub fn agent_respond(
    app: AppHandle,
    id: String,
    decision: crate::interactions::Decision,
) -> Result<crate::interactions::Snapshot, String> {
    respond_interaction(&app, &id, decision, "desktop")
}

/// Filename-safe fragment derived from a tab id.
fn safe_fragment(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn prompt_file(id: &str) -> std::path::PathBuf {
    std::env::temp_dir()
        .join(format!("velum-code-{}", safe_fragment(id)))
        .join("prompt.txt")
}

/// Each turn owns its staging file. Failed spawns and completed turns both
/// remove it, without racing a replacement turn or retaining prompt text.
struct StagedPrompt(std::path::PathBuf);
impl Drop for StagedPrompt {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        if let Some(dir) = self.0.parent() {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

/// Resolve the workspace for a new agent session: an explicit directory
/// must exist, otherwise the tab falls back to the user's home directory
/// (the historical default).
pub(crate) fn resolve_workspace(workspace: Option<String>) -> Result<std::path::PathBuf, String> {
    match workspace
        .map(|w| w.trim().to_owned())
        .filter(|w| !w.is_empty())
    {
        None => Ok(home_dir()),
        Some(dir) => {
            let path = std::path::PathBuf::from(&dir);
            if !path.is_dir() {
                return Err(format!("workspace is not a directory: {dir}"));
            }
            let canonical = std::fs::canonicalize(&path)
                .map_err(|e| format!("Cannot resolve the selected project: {e}"))?;
            // Keep Windows paths usable in CLI prompts and PowerShell LiteralPath.
            #[cfg(windows)]
            let canonical = {
                let text = canonical.display().to_string();
                if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
                    std::path::PathBuf::from(format!(r"\\{unc}"))
                } else {
                    std::path::PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text))
                }
            };
            Ok(canonical)
        }
    }
}

#[tauri::command]
pub fn agent_validate_workspace(workspace: Option<String>) -> Result<String, String> {
    let path = resolve_workspace(workspace)?;
    if !crate::app_context::readable(&path) {
        return Err(
            "Velum cannot list this folder. Choose another project or check Windows folder access."
                .into(),
        );
    }
    Ok(path.display().to_string())
}

fn headless_permission_denied(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    text.contains("permission")
        && (text.contains("auto-denied")
            || text.contains("soft-denied")
            || (text.contains("headless") && text.contains("cannot prompt")))
}

fn mark_permission_blocked(terminal: &mut Option<AgentEvent>, denied: bool) {
    if let Some(AgentEvent::TurnEnd { status, reason, .. }) = terminal {
        if denied && status != "cancelled" {
            *status = "blocked".into();
            *reason = Some("Antigravity blocked a tool because headless mode cannot ask for permission. On the desktop, choose Continue this conversation in terminal to answer native prompts. If needed, review /permissions or a scoped permissions.allow rule such as command(...) before retrying. Scheduled work is paused; partial output is not a completed task.".into());
        }
    }
}

/// Stop the current turn's process tree. Its supervisor observes the stop
/// even if a descendant has kept an output pipe open.
fn kill_session(state: &State<AgentState>, id: &str) {
    let session = state
        .sessions
        .lock()
        .ok()
        .and_then(|sessions| sessions.get(id).cloned());
    if let Some(session) = session {
        session.stop();
    }
}

/// Kill a child and its whole process tree, then reap it. Tree kill matters
/// on Windows: `muse` usually resolves to a `.cmd` shim, so the direct child
/// is `cmd` with `powershell`/`muse-bin` grandchildren. Killing only `cmd`
/// orphans them; they keep stdout open, the reader never sees EOF, and the
/// turn never ends (bricking the tab until the orphan exits on its own).
#[cfg(windows)]
pub(crate) fn terminate_tree(pid: u32) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x08000000;
    // taskkill /T terminates descendants first. Hidden like the exec spawn
    // itself so stopping a turn never flashes a console.
    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Bound provider inactivity and allow a short drain after process exit or
/// a terminal event. These timers live only in the owning turn's supervisor.
pub const SILENCE_WARN_MS: u64 = 120_000;
pub const SILENCE_FAIL_MS: u64 = 600_000;
const OUTPUT_DRAIN_MS: u64 = 2_000;
const PROCESS_POLL_MS: u64 = 20;

#[derive(PartialEq, Eq, Debug)]
pub enum Silence {
    Active,
    Warn,
    Expired,
}

pub fn silence_state(silent_ms: u64) -> Silence {
    if silent_ms >= SILENCE_FAIL_MS {
        Silence::Expired
    } else if silent_ms >= SILENCE_WARN_MS {
        Silence::Warn
    } else {
        Silence::Active
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Supervision {
    Continue,
    Warn,
    Expired,
    Finish,
}
struct Supervisor {
    last_output: std::time::Instant,
    settling: Option<std::time::Instant>,
    warned: bool,
}
impl Supervisor {
    fn new(started: std::time::Instant) -> Self {
        Self {
            last_output: started,
            settling: None,
            warned: false,
        }
    }
    fn observe(
        &mut self,
        now: std::time::Instant,
        activity: bool,
        terminal: bool,
        child: child_process::Status,
        pipes_closed: bool,
    ) -> Supervision {
        if activity {
            self.last_output = now;
        }
        if child != child_process::Status::Running || terminal {
            let settling = *self.settling.get_or_insert(now);
            if (pipes_closed && child != child_process::Status::Running)
                || now.saturating_duration_since(settling).as_millis() >= OUTPUT_DRAIN_MS as u128
            {
                return Supervision::Finish;
            }
            return Supervision::Continue;
        }
        let silent_ms = now
            .saturating_duration_since(self.last_output)
            .as_millis()
            .min(u64::MAX as u128) as u64;
        match silence_state(silent_ms) {
            Silence::Expired => Supervision::Expired,
            Silence::Warn if !self.warned => {
                self.warned = true;
                Supervision::Warn
            }
            _ => Supervision::Continue,
        }
    }
}

fn resolve_terminal(
    provider: Provider,
    terminal: Option<AgentEvent>,
    exit: Option<Option<i32>>,
    supervisor_failure: Option<String>,
    terminal_cleanup: bool,
    stderr: Option<String>,
) -> AgentEvent {
    let completed =
        matches!(&terminal, Some(AgentEvent::TurnEnd { status, .. }) if status == "completed");
    // A completion already read from this turn survives our own cleanup.
    // A user stop and an independently reported nonzero exit retain their
    // normal meaning.
    if (exit.is_none() || exit == Some(Some(0)))
        && ((terminal_cleanup && terminal.is_some()) || (completed && supervisor_failure.is_some()))
    {
        if let Some(event) = terminal {
            return event;
        }
    }
    if let Some(reason) = supervisor_failure {
        return AgentEvent::TurnEnd {
            status: "failed".into(),
            text: None,
            reason: Some(reason),
        };
    }
    if exit == Some(Some(0)) {
        if let Some(terminal) = terminal {
            return terminal;
        }
        return AgentEvent::TurnEnd {
            status: "failed".into(),
            text: None,
            reason: Some(format!("{} ended without a completion event. Open Terminal to check its sign-in and setup.", provider.label())),
        };
    }
    let (status, reason) = match exit {
        Some(code) => {
            let structured = match terminal {
                Some(AgentEvent::TurnEnd {
                    reason: Some(reason),
                    ..
                }) if !reason.is_empty() => Some(reason),
                _ => None,
            };
            (
                "failed",
                Some(structured.or(stderr).unwrap_or_else(|| {
                    format!("{} exited unexpectedly (code {code:?})", provider.label())
                })),
            )
        }
        None => ("cancelled", None),
    };
    AgentEvent::TurnEnd {
        status: status.into(),
        text: None,
        reason,
    }
}

struct TurnContext {
    child: Arc<SharedChild>,
    control: Option<crate::provider_control::Client>,
    tools: Option<crate::tool_bridge::Registration>,
    measurement: Arc<Mutex<crate::tool_bridge::Measurement>>,
    probe: Option<crate::workspace_access::Probe>,
    memory_mode: crate::memory::Capture,
    action_context: Option<crate::bot_actions::Context>,
    started: std::time::Instant,
    started_at: i64,
    usage_session: String,
    usage_baseline: Option<crate::provider_usage::TurnUsage>,
    muse_offset: u64,
}

/// Register a tab for headless turns, minting its stable muse session id
/// and binding its workspace directory. Replaces any session already
/// registered under `id`. A bad workspace leaves any existing session
/// untouched.
#[tauri::command]
#[allow(clippy::too_many_arguments)] // Preserve the named IPC arguments used by existing desktops.
pub fn agent_new(
    app: AppHandle,
    id: String,
    workspace: Option<String>,
    tab_id: Option<String>,
    provider: Option<Provider>,
    options: Option<RunOptions>,
    resume: Option<bool>,
    bot_id: Option<String>,
    task_id: Option<String>,
    skill_ids: Option<Vec<String>>,
) -> Result<NewInfo, String> {
    let state = app.state::<AgentState>();
    let workspace = resolve_workspace(workspace)?;
    let provider = provider.unwrap_or_default();
    let bot = bot_id
        .as_ref()
        .and_then(|id| app.state::<crate::bots::Store>().get(id).ok());
    let bot_id = bot.as_ref().map(|b| b.id.clone());
    // An explicit selection (including an empty one) wins; otherwise new
    // conversations start from the bot's default skills.
    let skill_ids = crate::skills::sanitize_selection(skill_ids.unwrap_or_else(|| {
        bot.as_ref()
            .map(|b| b.skill_ids.clone())
            .unwrap_or_default()
    }));
    let options = options.unwrap_or_default();
    options.validate(provider)?;
    let tab_id = tab_id.unwrap_or_else(|| id.clone());
    // A WebView reload can leave its native reader alive. Reattach to that
    // owner, including its pending approvals, instead of launching a rival.
    if resume.unwrap_or(false) {
        let sessions = state
            .sessions
            .lock()
            .map_err(|_| "Agent state unavailable.")?;
        if let Some((live_id, live)) = sessions
            .iter()
            .filter(|(_, live)| {
                live.tab_id == tab_id
                    && live.workspace == workspace
                    && live.provider == provider
                    && live.bot_id == bot_id
                    && live.task_id == task_id
            })
            .max_by_key(|(_, live)| live.registration)
        {
            if let Some(replay) = app
                .state::<crate::session_log::SessionLog>()
                .replay(live_id, 0)
            {
                let session_id = live
                    .session_id
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone();
                let yolo = live
                    .access
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .requested;
                let live_skills = live
                    .skill_ids
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone();
                return Ok(NewInfo {
                    live: Some(LiveInfo {
                        revision: replay.session.revision,
                        running: replay.session.running,
                        yolo,
                        terminal: state.terminal_owns(live),
                        skill_ids: live_skills.clone(),
                        queue: replay.session.queue,
                    }),
                    bot: live
                        .bot_identity
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .clone(),
                    id: live_id.clone(),
                    session_id,
                    skill_ids: live_skills,
                    workspace: workspace.display().to_string(),
                    workspace_notice: None,
                    restored: replay.events.into_iter().map(|entry| entry.event).collect(),
                    truncated: replay.truncated,
                });
            }
        }
    }
    let history = app.state::<crate::history::HistoryState>();
    let saved = if resume.unwrap_or(false) {
        history
            .load(&tab_id, &workspace.display().to_string(), provider)?
            .filter(|saved| saved.bot_id == bot_id)
    } else {
        None
    };
    let session_id = if let Some(saved) = &saved {
        saved.session_id.clone()
    } else {
        String::new()
    };
    let restored_mode = saved.as_ref().and_then(|s| s.permission_mode);
    let mut access = AccessState::new(&workspace, provider, restored_mode);
    // The provider mints new session IDs after the control handshake.
    access.fresh_session_pending = saved.is_none();
    let old = state
        .sessions
        .lock()
        .map_err(|_| "agent state is unavailable".to_string())?
        .insert(
            id.clone(),
            Arc::new(AgentSession {
                measurement_clock: Mutex::new(None),
                measurement: Mutex::new(None),
                tool_scope: Mutex::new(None),
                interactions: Mutex::new(None),
                registration: state.next_registration.fetch_add(1, Ordering::Relaxed),
                access: Mutex::new(access),
                bot_id: bot_id.clone(),
                bot_identity: Mutex::new(bot.as_ref().map(|p| p.identity())),
                task_id,
                shared_memory: Mutex::new(crate::memory::Session::default()),
                tab_id: tab_id.clone(),
                session_id: Mutex::new(session_id.clone()),
                provider,
                options: Mutex::new(options.clone()),
                skill_ids: Mutex::new(skill_ids.clone()),
                memory: Mutex::new(crate::memory::Session::default()),
                context_pack: Mutex::new(Default::default()),
                workspace: workspace.clone(),
                child: Mutex::new(None),
                running: Mutex::new(false),
                queue: Mutex::new(saved.as_ref().map(|s| s.queue.clone()).unwrap_or_default()),
                prompt: Mutex::new(None),
            }),
        );
    if let Some(old) = old {
        old.stop();
    }
    app.state::<crate::session_log::SessionLog>()
        .register_provider(&id, workspace.display().to_string(), provider);
    app.state::<crate::session_log::SessionLog>()
        .configure(&id, options);
    let truncated = saved.as_ref().is_some_and(|saved| saved.truncated);
    let mut restored = saved.map(|saved| saved.events).unwrap_or_default();
    if session_id.is_empty() {
        restored.push(AgentEvent::UsageReset);
    }
    for event in &restored {
        app.state::<crate::session_log::SessionLog>()
            .record(&id, event);
    }
    history.bind(
        &id,
        tab_id,
        workspace.display().to_string(),
        provider,
        session_id.clone(),
    );
    history.bind_bot(&id, bot_id);
    if let Some(mode) = restored_mode {
        history.permission_mode(&id, mode);
        app.state::<crate::session_log::SessionLog>()
            .set_yolo(&id, mode);
    }
    if let Some(profile) = &bot {
        emit(
            &app,
            &id,
            AgentEvent::BotIdentity {
                bot: profile.identity(),
            },
        );
    }
    if truncated {
        history.mark_truncated(&id);
    }
    crate::remote::changed(&app);
    Ok(NewInfo {
        live: None,
        bot: bot.map(|p| p.identity()),
        id,
        session_id,
        skill_ids,
        workspace: workspace.display().to_string(),
        workspace_notice: crate::workspace_access::project_required(&workspace, provider, false)
            .then(|| crate::workspace_access::PROFILE_ROOT_GUIDANCE.into()),
        restored,
        truncated,
    })
}

fn configuration_target<'a>(
    sessions: &'a HashMap<String, Arc<AgentSession>>,
    id: &str,
    by_tab: bool,
) -> Option<(&'a String, &'a Arc<AgentSession>)> {
    // A WebView reload can leave an older native session behind. Desktop model
    // controls belong to the most recently registered owner of that tab. Phone
    // controls carry an exact native ID and must continue targeting that ID.
    sessions
        .iter()
        .filter(|(key, session)| {
            if by_tab {
                session.tab_id == id
            } else {
                key.as_str() == id
            }
        })
        .max_by_key(|(_, session)| session.registration)
}

pub fn configure_session(
    app: &AppHandle,
    state: &AgentState,
    id: &str,
    options: RunOptions,
    by_tab: bool,
) -> Result<(), String> {
    let sessions = state
        .sessions
        .lock()
        .map_err(|_| "Agent state unavailable.")?;
    let (id, session) = configuration_target(&sessions, id, by_tab)
        .ok_or("Conversation is still starting. Try again in a moment.")?;
    if state.terminal_owns(session) {
        return Err("Close the continued terminal conversation before changing models.".into());
    }
    if *session
        .running
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
    {
        return Err("Wait for the current response or stop it before changing models.".into());
    }
    if !session
        .queue
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .items
        .is_empty()
    {
        return Err("Finish or clear queued messages before changing models.".into());
    }
    options.validate(session.provider)?;
    let model_changed = {
        let mut previous = session
            .options
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let changed = previous.model != options.model;
        *previous = options.clone();
        changed
    };
    if model_changed {
        *session
            .measurement
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        *session
            .measurement_clock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        emit(app, id, AgentEvent::UsageReset);
    }
    app.state::<crate::session_log::SessionLog>()
        .configure(id, options.clone());
    let _ = app.emit(
        "agent-options",
        serde_json::json!({"tab_id":session.tab_id,"options":options}),
    );
    crate::remote::changed(app);
    Ok(())
}
#[tauri::command]
pub fn agent_configure(
    app: AppHandle,
    state: State<AgentState>,
    tab_id: String,
    options: RunOptions,
) -> Result<(), String> {
    configure_session(&app, &state, &tab_id, options, true)
}

/// Replace a conversation's skill selection. Skills are read fresh at the
/// start of each turn, so unlike model changes this is safe mid-conversation
/// and simply applies from the next turn. Before the native session exists
/// the tab's saved selection still wins, because `agent_new` receives it.
#[tauri::command]
pub fn agent_configure_skills(
    app: AppHandle,
    state: State<AgentState>,
    tab_id: String,
    skill_ids: Vec<String>,
) -> Result<Vec<String>, String> {
    let skill_ids = crate::skills::sanitize_selection(skill_ids);
    let sessions = state
        .sessions
        .lock()
        .map_err(|_| "Agent state unavailable.")?;
    if let Some((_, session)) = configuration_target(&sessions, &tab_id, true) {
        *session
            .skill_ids
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = skill_ids.clone();
        let _ = app.emit(
            "agent-skills",
            serde_json::json!({"tab_id": tab_id, "skill_ids": skill_ids}),
        );
        crate::remote::changed(&app);
    }
    Ok(skill_ids)
}

pub fn session_skill_ids(state: &AgentState, tab_id: &str) -> Vec<String> {
    let Ok(sessions) = state.sessions.lock() else {
        return Vec::new();
    };
    configuration_target(&sessions, tab_id, false)
        .map(|(_, session)| {
            session
                .skill_ids
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
        })
        .unwrap_or_default()
}

/// Run one prompt against the tab's provider and conversation.
/// When `yolo` is set, `--yolo` disables approval and sandboxing for the turn.
/// Pending messages are shared by desktop and phone and run in submission order.
#[tauri::command]
pub fn agent_send(
    app: AppHandle,
    state: State<AgentState>,
    id: String,
    prompt: String,
    yolo: bool,
    remote: Option<bool>,
) -> Result<TurnInfo, String> {
    send_inner(app, state, id, prompt, yolo, remote, false, None)
}

#[tauri::command]
pub fn agent_check_access(
    app: AppHandle,
    state: State<AgentState>,
    id: String,
    yolo: bool,
) -> Result<TurnInfo, String> {
    send_inner(
        app,
        state,
        id,
        "Check workspace access (Velum diagnostics)".into(),
        yolo,
        None,
        true,
        None,
    )
}

fn change_permissions(app: &AppHandle, id: &str, session: &AgentSession, yolo: bool) -> bool {
    let mut resume = session
        .session_id
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut access = session
        .access
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let changed = access.change(yolo, !resume.is_empty());
    if changed {
        *resume = String::new();
        *session
            .memory
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Default::default();
        *session
            .shared_memory
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Default::default();
        *session
            .context_pack
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Default::default();
        app.state::<crate::history::HistoryState>()
            .resume_id(id, &resume);
        *session
            .measurement
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        *session
            .measurement_clock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        emit(app, id, AgentEvent::UsageReset);
        emit(app, id, AgentEvent::Notice { text: format!("Permission mode is now {}. The next turn starts a fresh provider conversation; the visible transcript is retained, but previous provider context is not replayed. Workspace checks were invalidated. Run Test agent access to verify this mode.", crate::workspace_access::mode(yolo)) });
    }
    let _ = app.emit(
        "agent-permissions",
        serde_json::json!({"tab_id":session.tab_id,"yolo":yolo}),
    );
    app.state::<crate::session_log::SessionLog>()
        .set_yolo(id, yolo);
    crate::remote::changed(app);
    changed
}

pub fn session_yolo(app: &AppHandle, id: &str) -> bool {
    let state = app.state::<AgentState>();
    let Ok(sessions) = state.sessions.lock() else {
        return false;
    };
    sessions
        .get(id)
        .map(|s| {
            s.access
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .requested
        })
        .unwrap_or(false)
}

#[tauri::command]
pub fn agent_set_permissions(
    app: AppHandle,
    state: State<AgentState>,
    id: String,
    yolo: bool,
) -> Result<serde_json::Value, String> {
    let sessions = state
        .sessions
        .lock()
        .map_err(|_| "Agent state unavailable.")?;
    let session = sessions.get(&id).ok_or("Conversation is still starting.")?;
    if state.terminal_owns(session) {
        return Err(
            "Close the continued terminal conversation before changing permissions.".into(),
        );
    }
    if *session
        .running
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
    {
        return Err("Wait for the current turn or stop it before changing permissions.".into());
    }
    if !session
        .queue
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .items
        .is_empty()
    {
        return Err("Finish or clear queued messages before changing permissions.".into());
    }
    let changed = change_permissions(&app, &id, session, yolo);
    Ok(serde_json::json!({"yolo":yolo,"new_session":changed,"checks_invalidated":changed}))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AttachmentInfo {
    pub name: String,
    pub path: String,
    pub relative_path: String,
    pub size_bytes: usize,
    pub mime_type: String,
}

pub fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    let clean: String = input.chars().filter(|c| !c.is_whitespace()).collect();
    let mut table = [0xFFu8; 256];
    for (i, &b) in b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
        .iter()
        .enumerate()
    {
        table[b as usize] = i as u8;
    }
    let bytes = clean.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return Err("Invalid base64 payload length.".into());
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.chunks(4) {
        let mut b = [0u32; 4];
        let mut pad = 0;
        for (i, &c) in chunk.iter().enumerate() {
            if c == b'=' {
                pad += 1;
                b[i] = 0;
            } else {
                let v = table[c as usize];
                if v == 0xFF {
                    return Err("Invalid base64 character.".into());
                }
                b[i] = v as u32;
            }
        }
        let triple = (b[0] << 18) | (b[1] << 12) | (b[2] << 6) | b[3];
        out.push(((triple >> 16) & 0xFF) as u8);
        if pad < 2 {
            out.push(((triple >> 8) & 0xFF) as u8);
        }
        if pad < 1 {
            out.push((triple & 0xFF) as u8);
        }
    }
    Ok(out)
}

#[tauri::command]
pub fn agent_save_attachment(
    workspace: Option<String>,
    name: String,
    data_base64: String,
) -> Result<AttachmentInfo, String> {
    let (mime_type, payload) = if let Some((meta, rest)) = data_base64.split_once(";base64,") {
        let mime = meta.strip_prefix("data:").unwrap_or("image/png");
        (mime.to_string(), rest)
    } else {
        ("image/png".to_string(), data_base64.as_str())
    };

    let bytes = decode_base64(payload)?;
    if bytes.len() > 25 * 1024 * 1024 {
        return Err("Attachment exceeds maximum allowed size of 25 MB.".into());
    }

    let base_name: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_' || *c == '.')
        .collect();
    let base_name = if base_name.is_empty() {
        "image.png".to_string()
    } else {
        base_name
    };

    let ext = std::path::Path::new(&base_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_else(|| "png".to_string());

    let stem = std::path::Path::new(&base_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("photo");

    let timestamp = chrono::Utc::now().format("%Y%m%d_%H%M%S");
    let safe_filename = format!("{stem}_{timestamp}.{ext}");

    let (dir, relative_path) = if let Some(ws) = workspace.filter(|w| !w.is_empty()) {
        let ws_path = std::path::PathBuf::from(ws);
        if ws_path.is_dir() {
            let att_dir = ws_path.join(".attachments");
            let _ = std::fs::create_dir_all(&att_dir);
            (att_dir, format!(".attachments/{safe_filename}"))
        } else {
            let temp_dir = std::env::temp_dir().join("velum-code-attachments");
            let _ = std::fs::create_dir_all(&temp_dir);
            (
                temp_dir.clone(),
                temp_dir.join(&safe_filename).to_string_lossy().to_string(),
            )
        }
    } else {
        let temp_dir = std::env::temp_dir().join("velum-code-attachments");
        let _ = std::fs::create_dir_all(&temp_dir);
        (
            temp_dir.clone(),
            temp_dir.join(&safe_filename).to_string_lossy().to_string(),
        )
    };

    let file_path = dir.join(&safe_filename);
    std::fs::write(&file_path, &bytes).map_err(|e| format!("Failed to save attachment: {e}"))?;

    let canonical = std::fs::canonicalize(&file_path).unwrap_or(file_path);

    Ok(AttachmentInfo {
        name: safe_filename,
        path: canonical.display().to_string(),
        relative_path,
        size_bytes: bytes.len(),
        mime_type,
    })
}

#[allow(clippy::too_many_arguments)]
fn send_inner(
    app: AppHandle,
    state: State<AgentState>,
    id: String,
    prompt: String,
    yolo: bool,
    remote: Option<bool>,
    check_access: bool,
    queued_id: Option<String>,
) -> Result<TurnInfo, String> {
    crate::message_queue::validate_prompt(&prompt)?;
    // Serialize registration with stop/destroy and competing sends until
    // the new child is owned by this session.
    let sessions = state
        .sessions
        .lock()
        .map_err(|_| "agent state is unavailable".to_string())?;
    if state.updating.load(Ordering::SeqCst) {
        return Err("Velum is restarting to install an update. Try again after it reopens.".into());
    }
    if state.startup_pending() {
        return Err("Velum is checking for updates at startup. Try again when it opens.".into());
    }
    let session = sessions
        .get(&id)
        .ok_or_else(|| "agent session not found; reopen the tab".to_string())?;
    if state.terminal_owns(session) {
        return Err("This conversation is open in Terminal. Exit that terminal before sending another chat message.".into());
    }
    let running = *session
        .running
        .lock()
        .map_err(|_| "Agent state unavailable.")?;
    let (prompt, yolo, remote) = {
        let mut queue = session
            .queue
            .lock()
            .map_err(|_| "Message queue unavailable.")?;
        if let Some(message_id) = &queued_id {
            if running
                || queue.paused
                || queue
                    .items
                    .first()
                    .is_none_or(|item| &item.id != message_id)
            {
                return Err("The queued message is no longer ready to start.".into());
            }
            let item = &queue.items[0];
            (item.prompt.clone(), item.yolo, Some(item.remote))
        } else if running || queue.paused || !queue.items.is_empty() {
            if check_access || app.state::<crate::automation::Store>().managed(&id) {
                return Err("Wait for the current response and pending messages before starting this operation.".into());
            }
            let turn_id = queue.push(prompt, yolo, remote.unwrap_or(false))?;
            emit(
                &app,
                &id,
                AgentEvent::QueueState {
                    queue: queue.clone(),
                    running,
                },
            );
            return Ok(TurnInfo {
                id,
                turn_id,
                queued: true,
            });
        } else {
            (prompt, yolo, remote)
        }
    };
    let session = Arc::clone(session);
    let managed = app.state::<crate::automation::Store>().managed(&id);
    if managed
        && state
            .terminal_leases
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .any(|(_, path)| {
                std::fs::canonicalize(path).ok() == std::fs::canonicalize(&session.workspace).ok()
            })
    {
        return Err(
            "Close the continued terminal in this project before starting scheduled work.".into(),
        );
    }
    if sessions.iter().any(|(other_id, other)| {
        other_id != &id
            && *other
                .running
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
            && std::fs::canonicalize(&other.workspace).ok()
                == std::fs::canonicalize(&session.workspace).ok()
            && (managed || app.state::<crate::automation::Store>().managed(other_id))
    }) {
        return Err("Scheduled work and chat cannot run together in the same workspace. Wait for the current turn or stop it first.".into());
    }
    let bot = session
        .bot_id
        .as_ref()
        .and_then(|id| app.state::<crate::bots::Store>().get(id).ok());
    if bot.as_ref().is_some_and(|bot| !bot.enabled) {
        return Err("This bot is disabled. Enable it from Bots before starting work.".into());
    }
    let provider = session.provider;
    // Apply the requested mode even when workspace validation prevents launch.
    // A rejected Standard turn must not leave stale unrestricted diagnostics.
    change_permissions(&app, &id, &session, yolo);
    if !check_access
        && crate::workspace_access::project_required(&session.workspace, provider, yolo)
    {
        return Err(crate::workspace_access::PROFILE_ROOT_GUIDANCE.into());
    }
    let cli_path = provider.resolve().ok_or_else(|| provider.missing())?;
    let session_id = session
        .session_id
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    let workspace = &session.workspace;
    let probe = if check_access {
        let mut access = session
            .access
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        access.host = Some(crate::workspace_access::host_probe(workspace, true));
        let mut probe = crate::workspace_access::Probe::prepare(
            workspace,
            format!("{} agent tools", provider.label()),
            yolo,
            access.revision,
        );
        probe.report.running = true;
        access.agent = probe.report.clone();
        Some(probe)
    } else {
        None
    };
    let mut pending = PendingProbe {
        probe,
        session: Arc::clone(&session),
    };
    // Prompt via file so quoting/newlines can never corrupt argv.
    let turn_id = uuid::Uuid::new_v4().to_string();
    let staged = StagedPrompt(prompt_file(&turn_id));
    let file = &staged.0;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("failed to stage prompt: {e}"))?;
    }
    let mut next_memory = session
        .memory
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    let mut next_shared = session
        .shared_memory
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    let memory_result = if let Some(probe) = &pending.probe {
        Ok((
            probe.prompt(provider),
            crate::memory::Usage::default(),
            crate::memory::Capture::Manual,
        ))
    } else if let Some(bot) = &bot {
        (|| {
            let global = app.state::<crate::memory::Store>();
            let shared_budget = if bot.shared_memory {
                bot.memory_budget / 3
            } else {
                0
            };
            let (shared, shared_usage, _) = global.prepare_limited(
                &workspace.display().to_string(),
                &prompt,
                &mut next_shared,
                Some(shared_budget),
                false,
            )?;
            let private = app.state::<crate::bots::Store>().memory(&bot.id)?;
            let (own, mut usage, mode) = private.prepare_limited(
                &workspace.display().to_string(),
                &prompt,
                &mut next_memory,
                Some(bot.memory_budget - shared_usage.bytes),
                true,
            )?;
            usage.bytes += shared_usage.bytes;
            usage.reasons.extend(shared_usage.reasons);
            usage.titles.extend(shared_usage.titles);
            usage.budget_bytes = bot.memory_budget;
            Ok((
                format!("{}{own}", shared.strip_suffix(&prompt).unwrap_or("")),
                usage,
                mode,
            ))
        })()
    } else {
        app.state::<crate::memory::Store>().prepare(
            &workspace.display().to_string(),
            &prompt,
            &mut next_memory,
        )
    };
    let (mut prepared, memory_usage, memory_mode) = match memory_result {
        Ok(value) => value,
        Err(error) => {
            emit(
                &app,
                &id,
                AgentEvent::Notice {
                    text: format!("Memory unavailable: {error}. Sending without memory."),
                },
            );
            (
                prompt.clone(),
                crate::memory::Usage::default(),
                crate::memory::Capture::Manual,
            )
        }
    };
    let action_context = if let Some(bot) = bot.as_ref().filter(|_| !check_access) {
        let identity = app.state::<crate::bots::Store>().context(bot)?;
        let (context, board) = crate::bot_actions::prepare(
            &app,
            bot,
            &workspace.display().to_string(),
            session.task_id.as_deref(),
            &turn_id,
        )?;
        prepared = format!("{identity}{board}\n{prepared}");
        Some(context)
    } else {
        None
    };
    let skills_block = if check_access {
        String::new()
    } else {
        let ids = session
            .skill_ids
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if ids.is_empty() {
            String::new()
        } else {
            let context = app.state::<crate::skills::SkillState>().context(&ids);
            if !context.skipped.is_empty() {
                emit(
                    &app,
                    &id,
                    AgentEvent::Notice {
                        text: format!(
                            "Skills not applied this turn: {}. Open Skills to review your selection.",
                            context.skipped.join("; ")
                        ),
                    },
                );
            }
            context.block
        }
    };
    let options = session
        .options
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    let antigravity_guard = if session.provider == Provider::Antigravity && !check_access {
        "Provider response requirement: Always emit visible text in your final response to conclude a turn cleanly. Never end a turn with internal thinking alone or an empty message, as Antigravity's function-calling parser requires non-empty output.\n\n"
    } else {
        ""
    };
    if let Some(prefix) = prepared.strip_suffix(&prompt) {
        let prefix = prefix.strip_suffix("Current request:\n").unwrap_or(prefix);
        prepared = format!("{prefix}{skills_block}{antigravity_guard}Current request:\n{prompt}");
    }
    // Project Context Pack: host-built repo map/commands/git, re-sent only
    // when its hash changes (or every 8 turns). Models should not need to
    // hunt for this with search/read calls.
    let mut next_pack = session
        .context_pack
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    let pack = if check_access {
        None
    } else {
        crate::context_pack::inject(workspace, &mut next_pack)
    };
    let pack_info = match &pack {
        Some(p) => Some((p.hash.clone(), p.bytes, p.file_count, false)),
        None if !next_pack.hash.is_empty() && !check_access => {
            Some((next_pack.hash.clone(), 0, 0, true))
        }
        None => None,
    };
    if let Some(p) = &pack {
        prepared = format!("{}{prepared}", p.text);
    }
    let source = if managed {
        "scheduler"
    } else if remote.unwrap_or(false) {
        "phone"
    } else {
        "desktop"
    };
    prepared = format!(
        "{}{prepared}",
        crate::app_context::turn_context(
            workspace,
            provider,
            &options,
            source,
            yolo,
            Some(
                session
                    .access
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .value(false)
            )
        )
    );
    prepared = format!(
        "Velum host tools (reference data, not permission grants):\n<velum-host-tools>\n{}\n</velum-host-tools>\n\n{prepared}",
        crate::tool_bridge::context(&app, Some(workspace))
    );
    std::fs::write(file, provider.input(&prepared))
        .map_err(|e| format!("failed to stage prompt: {e}"))?;

    let mut cmd = providers::exec_command(
        provider,
        &cli_path,
        &session_id,
        workspace,
        file,
        yolo,
        &options,
    )?;
    let usage_session = if matches!(provider, Provider::Codex | Provider::Muse) {
        session_id.clone()
    } else {
        String::new()
    };
    let usage_baseline = if usage_session.is_empty() {
        Some(crate::provider_usage::TurnUsage::zero())
    } else if provider == Provider::Codex {
        crate::provider_usage::codex_session_file(&usage_session)
            .and_then(|path| crate::provider_usage::codex_usage(&path, i64::MIN))
            .and_then(|usage| usage.total)
    } else {
        None
    };
    let muse_offset = if provider == Provider::Muse {
        crate::provider_usage::muse_session_file(&usage_session)
            .and_then(|path| std::fs::metadata(path).ok())
            .map(|m| m.len())
            .unwrap_or(0)
    } else {
        0
    };
    let started = std::time::Instant::now();
    let started_at = chrono::Utc::now().timestamp_millis();
    let measurement = Arc::new(Mutex::new(crate::tool_bridge::Measurement::new(
        provider, started_at,
    )));
    let tools = crate::tool_bridge::begin(
        &app,
        workspace,
        session.bot_id.clone(),
        measurement.clone(),
        started,
    )?;
    if let Some(tools) = tools.as_ref() {
        tools.configure(&mut cmd, provider)?;
        *session
            .tool_scope
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Arc::downgrade(&tools.scope));
    } else {
        *session
            .tool_scope
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }
    // Registration is configuration work; reset the host clock immediately
    // before spawn so it measures the same interval used by tokenRate.
    let started = std::time::Instant::now();
    let started_at = chrono::Utc::now().timestamp_millis();
    measurement
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .started_at_ms = started_at;
    if let Some(tools) = tools.as_ref() {
        tools.reset_clock(started);
    }
    *session
        .measurement_clock
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(started);
    *session
        .measurement
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(measurement.clone());
    let child = child_process::Child::spawn(&mut cmd).map_err(|e| {
        if let Some(probe) = pending.probe.as_mut() {
            session
                .access
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .agent = probe.finish();
        }
        format!("failed to launch `{}`: {e}", cli_path.display())
    })?;
    {
        let mut access = session
            .access
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        access.applied = Some(yolo);
        access.fresh_session_pending = false;
    }
    app.state::<crate::history::HistoryState>()
        .permission_mode(&id, yolo);

    let mut child = child;
    // Claude receives composer images as content blocks; anything else keeps
    // its path reference in the prompt text.
    let (images, skipped_images) = if provider == Provider::Claude && !check_access {
        crate::claude_control::attachments(&prompt, workspace)
    } else {
        (vec![], vec![])
    };
    let control = if matches!(
        provider,
        Provider::Muse | Provider::Codex | Provider::Claude
    ) {
        let input = child
            .stdin
            .take()
            .ok_or("Could not capture the provider's control input.")?;
        let (broker, controls) = crate::interactions::Broker::new(turn_id.clone());
        let client = match provider {
            Provider::Muse => {
                let muse = crate::muse_msp::Client::new(
                    input,
                    broker.clone(),
                    controls,
                    session_id.clone(),
                    workspace.display().to_string(),
                    prepared,
                    prompt.clone(),
                    options.clone(),
                    yolo,
                )?;
                crate::provider_control::Client::Muse(Box::new(muse))
            }
            Provider::Codex => {
                let codex = crate::codex_control::Client::new(
                    input,
                    broker.clone(),
                    controls,
                    session_id.clone(),
                    workspace.display().to_string(),
                    prepared,
                    options.clone(),
                    yolo,
                    usage_baseline.clone(),
                )?;
                crate::provider_control::Client::Codex(Box::new(codex))
            }
            _ => {
                let claude = crate::claude_control::Client::new(
                    input,
                    broker.clone(),
                    controls,
                    &prepared,
                    &images,
                )?;
                crate::provider_control::Client::Claude(Box::new(claude))
            }
        };
        *session
            .interactions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(broker);

        Some(client)
    } else {
        *session
            .interactions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        None
    };
    *session
        .memory
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = next_memory;
    *session
        .shared_memory
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = next_shared;
    *session
        .context_pack
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = next_pack;
    let stdout = child.stdout.take().ok_or_else(|| {
        let _ = child.kill();
        "could not capture agent output".to_string()
    })?;
    let stderr = child.stderr.take();
    let output = child_process::Output::new(stdout, stderr)
        .map_err(|error| format!("Could not capture agent output: {error}"))?;
    let child = Arc::new(SharedChild::new(child));
    {
        *session
            .prompt
            .lock()
            .map_err(|_| "agent state is unavailable".to_string())? = Some(file.clone());
        *session
            .running
            .lock()
            .map_err(|_| "agent state is unavailable".to_string())? = true;
        // The child handle stays here so `agent_stop` can kill it; the
        // reader thread reaps it after EOF.
        *session
            .child
            .lock()
            .map_err(|_| "agent state is unavailable".to_string())? = Some(Arc::clone(&child));
    }
    if queued_id.is_some() {
        let mut queue = session
            .queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        queue.items.remove(0);
        emit(
            &app,
            &id,
            AgentEvent::QueueState {
                queue: queue.clone(),
                running: true,
            },
        );
    }
    if let Some(bot) = bot {
        let identity = bot.identity();
        let mut previous = session
            .bot_identity
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if previous.as_ref() != Some(&identity) {
            *previous = Some(identity.clone());
            emit(&app, &id, AgentEvent::BotIdentity { bot: identity });
        }
    }
    emit(
        &app,
        &id,
        AgentEvent::TurnStart {
            prompt,
            remote: remote.unwrap_or(false),
            queued: queued_id.is_some(),
        },
    );
    // Publish admission before allowing another sender or Stop to interleave.
    drop(sessions);
    emit(
        &app,
        &id,
        AgentEvent::TurnMetrics {
            measurement: measurement
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone(),
        },
    );
    emit(
        &app,
        &id,
        AgentEvent::MemoryContext {
            titles: memory_usage.titles,
            reasons: memory_usage.reasons,
            bytes: memory_usage.bytes,
            budget_bytes: memory_usage.budget_bytes,
        },
    );
    if let Some((hash, bytes, files, cached)) = pack_info {
        emit(
            &app,
            &id,
            AgentEvent::ContextPack {
                hash,
                bytes,
                files,
                cached,
            },
        );
    }
    if !skipped_images.is_empty() {
        emit(
            &app,
            &id,
            AgentEvent::Notice {
                text: format!(
                    "Sent as file references instead of images: {}.",
                    skipped_images.join("; ")
                ),
            },
        );
    }
    spawn_reader(
        app,
        id.clone(),
        session,
        staged,
        output,
        TurnContext {
            child,
            control,
            tools,
            measurement,
            probe: pending.probe.take(),
            memory_mode,
            action_context,
            started,
            started_at,
            usage_session,
            usage_baseline,
            muse_offset,
        },
    );
    Ok(TurnInfo {
        id,
        turn_id,
        queued: false,
    })
}

fn start_next(app: &AppHandle, id: &str) {
    let state = app.state::<AgentState>();
    let next = {
        let sessions = state
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        sessions.get(id).and_then(|session| {
            if *session
                .running
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
            {
                return None;
            }
            let queue = session
                .queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            (!queue.paused)
                .then(|| queue.items.first().cloned())
                .flatten()
        })
    };
    let Some(next) = next else {
        return;
    };
    if let Err(error) = send_inner(
        app.clone(),
        state,
        id.into(),
        next.prompt,
        next.yolo,
        Some(next.remote),
        false,
        Some(next.id.clone()),
    ) {
        let sessions = app.state::<AgentState>();
        let sessions = sessions
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(session) = sessions.get(id) {
            let mut queue = session
                .queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if !queue.paused && queue.items.first().is_some_and(|item| item.id == next.id) {
                queue.pause(&format!("Could not start the queued message: {error}"));
                emit(
                    app,
                    id,
                    AgentEvent::QueueState {
                        queue: queue.clone(),
                        running: false,
                    },
                );
            }
        }
    }
}

pub fn queue_request(
    app: &AppHandle,
    id: &str,
    request: crate::message_queue::Request,
) -> Result<crate::message_queue::Snapshot, String> {
    let state = app.state::<AgentState>();
    let snapshot = {
        let sessions = state
            .sessions
            .lock()
            .map_err(|_| "Agent state unavailable.")?;
        let session = sessions.get(id).ok_or("Conversation is unavailable.")?;
        let mut queue = session
            .queue
            .lock()
            .map_err(|_| "Message queue unavailable.")?;
        if matches!(request, crate::message_queue::Request::Load {}) {
            return Ok(queue.clone());
        }
        queue.apply(request)?;
        let snapshot = queue.clone();
        emit(
            app,
            id,
            AgentEvent::QueueState {
                queue: snapshot.clone(),
                running: *session
                    .running
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()),
            },
        );
        snapshot
    };
    start_next(app, id);
    Ok(snapshot)
}

#[tauri::command]
pub fn agent_queue(
    app: AppHandle,
    id: String,
    request: crate::message_queue::Request,
) -> Result<crate::message_queue::Snapshot, String> {
    queue_request(&app, &id, request)
}

/// Stop the tab's running turn, if any. Always succeeds.
#[tauri::command]
pub fn agent_stop(app: AppHandle, state: State<AgentState>, id: String) -> Result<(), String> {
    {
        let sessions = state
            .sessions
            .lock()
            .map_err(|_| "Agent state unavailable.")?;
        if let Some(session) = sessions.get(&id) {
            let mut queue = session
                .queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if !queue.items.is_empty() {
                queue.pause("Stopped. Pending messages will wait until you resume the queue.");
                emit(
                    &app,
                    &id,
                    AgentEvent::QueueState {
                        queue: queue.clone(),
                        running: *session
                            .running
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner()),
                    },
                );
            }
        }
    }
    kill_session(&state, &id);
    Ok(())
}

/// Drop the tab's agent session, stopping any running turn and removing
/// its staged prompt. The muse-side session log is left on disk.
#[tauri::command]
pub fn agent_destroy(app: AppHandle, state: State<AgentState>, id: String) -> Result<(), String> {
    let session = state
        .sessions
        .lock()
        .ok()
        .and_then(|mut sessions| sessions.remove(&id));
    if let Some(session) = session {
        session.stop();
    }
    if let Err(error) = app
        .state::<crate::history::HistoryState>()
        .unbind(&id, &app.state::<crate::session_log::SessionLog>())
    {
        let _ = app.emit("history-status", Some(error));
    }
    app.state::<crate::session_log::SessionLog>().remove(&id);
    crate::remote::changed(&app);
    Ok(())
}

mod turn;
use turn::spawn_reader;
#[cfg(test)]
mod tests;
