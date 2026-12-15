//! Transcript model for the native shell's threads.
use gpui::SharedString;
use gpui_component::IconName;
use velum_code_lib::headless::{Provider, RunOptions, Snapshot};

use crate::status_monitor::RunMonitor;

#[derive(Clone)]
pub enum Entry {
    User(SharedString),
    Steer(SharedString),
    Artifact(Box<crate::backend::ArtifactCard>),
    Thinking {
        label: SharedString,
        body: SharedString,
        duration_ms: Option<u64>,
    },
    Tool {
        icon: IconName,
        title: SharedString,
        input: SharedString,
        detail: SharedString,
        state: ToolState,
        elapsed_ms: Option<u64>,
    },
    Assistant(SharedString),
    Notice {
        text: SharedString,
        error: bool,
    },
}

#[derive(Clone, Copy, PartialEq)]
pub enum ToolState {
    Running,
    Done,
    Failed,
}

pub struct Thread {
    pub title: SharedString,
    pub bot: SharedString,
    pub when: SharedString,
    pub running: bool,
    pub entries: Vec<Entry>,
    /// Backend session id for live threads.
    pub session: Option<String>,
    /// Durable conversation id history is keyed by.
    pub tab: Option<String>,
    /// Transcript row of each running tool, by the runner's task id.
    pub tools: std::collections::HashMap<String, usize>,
    /// Pending approvals and questions for this conversation.
    pub approvals: Snapshot,
    /// Selected options per question id, while a question waits for an answer.
    pub selections: std::collections::HashMap<String, Vec<String>>,
    /// Model and reasoning level this conversation runs with.
    pub options: RunOptions,
    /// The provider this conversation runs on; fixed for its lifetime.
    pub provider: Provider,
    /// The workspace folder this conversation runs in, once registered.
    pub workspace: String,
    /// The bot identity this conversation runs as, if any.
    pub bot_id: Option<String>,
    /// Per-thread tool auto-approval override (used by bot threads so a bot's
    /// `auto_approve_tools` setting applies without mutating global `yolo`).
    pub yolo: Option<bool>,
    /// Latest reported context window occupancy for this conversation.
    pub context_used: Option<u64>,
    pub context_window: Option<u64>,
    pub context_estimated: bool,
    /// Latest reported provider rate-limit windows for this conversation.
    pub rate_limits: Vec<crate::backend::LimitWindow>,
    /// Live agent plan/todo items reported by the backend.
    pub todos: Vec<crate::backend::TodoItem>,
    /// Live pending message queue snapshot waiting behind the active turn.
    pub queue: crate::backend::QueueSnapshot,
    /// Unsent composer draft preserved per thread across tab switches & restarts.
    pub draft: String,
    /// File/folder paths attached to the next message in this thread.
    pub pending_context: Vec<String>,
    /// Active Velum skill IDs attached to this conversation (applied per turn).
    pub skill_ids: Vec<String>,
    /// Active Velum Bead ID pinned to this conversation (injected into turn context).
    pub active_bead_id: Option<String>,
    /// Live Antigravity-style status monitor & elapsed timer for this thread.
    pub monitor: RunMonitor,
}

/// A thread bound to a live backend session.
pub fn live_thread(
    session: String,
    tab: String,
    provider: Provider,
    options: RunOptions,
) -> Thread {
    Thread {
        title: "New conversation".into(),
        bot: provider.label().into(),
        when: "now".into(),
        running: false,
        entries: vec![Entry::Notice {
            text: format!(
                "Connected to the Velum agent runner ({}). Messages run real turns.",
                provider.label()
            )
            .into(),
            error: false,
        }],
        session: Some(session),
        tab: Some(tab),
        tools: Default::default(),
        approvals: Snapshot::default(),
        selections: Default::default(),
        options,
        provider,
        workspace: String::new(),
        bot_id: None,
        yolo: None,
        context_used: None,
        context_window: None,
        context_estimated: false,
        rate_limits: Vec::new(),
        todos: Vec::new(),
        queue: crate::backend::QueueSnapshot::default(),
        draft: String::new(),
        pending_context: Vec::new(),
        skill_ids: Vec::new(),
        active_bead_id: None,
        monitor: RunMonitor::default(),
    }
}

/// Icon for a tool name as the runner reports it.
pub fn tool_icon(name: &str) -> IconName {
    let name = name.to_ascii_lowercase();
    if name.contains("bash")
        || name.contains("shell")
        || name.contains("command")
        || name.contains("powershell")
    {
        IconName::SquareTerminal
    } else if name.contains("search")
        || name.contains("grep")
        || name.contains("glob")
        || name.contains("find")
    {
        IconName::Search
    } else if name.contains("web") || name.contains("fetch") || name.contains("browser") {
        IconName::Globe
    } else if name.contains("edit")
        || name.contains("write")
        || name.contains("read")
        || name.contains("file")
    {
        IconName::FileText
    } else {
        IconName::Settings2
    }
}
