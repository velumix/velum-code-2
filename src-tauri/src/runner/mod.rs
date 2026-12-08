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
    prompt_reuse: Mutex<prompt::PromptReuse>,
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
        serde_json::json!({
            "host": self.host.as_ref().map(report),
            "agent": report(&self.agent),
            "permissions": {
                "requested_mode": crate::workspace_access::mode(self.requested),
                "launched_mode": self.applied.map(crate::workspace_access::mode),
                "revision": self.revision,
                "effective": self.restrictions,
                "session_transition": "Mode changes start a fresh provider conversation. The visible transcript remains; previous provider context is not replayed."
            }
        })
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

mod attachments;
mod dispatch;
mod prompt;
mod sessions;
mod state;
mod supervision;
mod turn;

pub use attachments::*;
pub use dispatch::*;
pub use sessions::*;
#[allow(unused_imports)]
pub use supervision::{silence_state, Silence, SILENCE_FAIL_MS, SILENCE_WARN_MS};

#[cfg(windows)]
pub(crate) use supervision::terminate_tree;

use supervision::{
    headless_permission_denied, kill_session, mark_permission_blocked, prompt_file,
    resolve_terminal, StagedPrompt, Supervision, Supervisor, PROCESS_POLL_MS,
};
#[cfg(test)]
use supervision::{safe_fragment, OUTPUT_DRAIN_MS};
use turn::spawn_reader;

#[cfg(test)]
mod tests;
