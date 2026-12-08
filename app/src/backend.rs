//! Bridge to Velum's agent backend, running headless in this process.
//!
//! The backend is the same runner the WebView app uses (providers, tools,
//! memory, bots); it runs on its own thread and its `agent-event` and
//! `agent-interactions` payloads are decoded here into the few shapes the
//! transcript and approval cards render.
use futures::channel::{mpsc, oneshot};
use serde_json::Value;
use velum_code_lib::headless;

pub use velum_code_lib::headless::{
    AgentEvent, Answer, BotProfile, BotsView, Catalog, Decision, KanbanBoard, KanbanCard,
    KanbanRequest, MemoryRequest, MemoryView, NewInfo, PluginInstalled, PluginPreview, Provider,
    ProviderInfo, Request, RunOptions, Snapshot, Summary,
};

pub use velum_code_lib::headless::{open_terminal_path, resolve_terminal_path, user_shell};

pub type AppHandle = tauri::AppHandle;

/// One message from the backend thread.
pub enum Event {
    /// A runner event: turn, reply, tool or notice.
    Agent(String),
    /// A change to a conversation's pending approvals/questions.
    Interactions(String),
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
                let events = event_tx.clone();
                headless::on_agent_event(&app, move |payload| {
                    let _ = events.unbounded_send(Event::Agent(payload.to_owned()));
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

/// Every bot profile; blocking file IO, so call it from a worker.
pub fn bots(app: &AppHandle) -> Result<BotsView, String> {
    headless::bots(app)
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

/// What the transcript needs from one agent event.
pub enum Update {
    TurnStart {
        prompt: String,
    },
    AssistantDelta(String),
    Activity(String),
    Reasoning,
    ToolStart {
        task_id: String,
        name: String,
        detail: Option<String>,
    },
    ToolOutput {
        task_id: String,
        text: String,
    },
    ToolEnd {
        task_id: String,
        failed: bool,
    },
    TurnEnd {
        error: Option<String>,
    },
    Notice(String),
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
        "assistant_delta" => Update::AssistantDelta(text("text")?),
        "activity" => Update::Activity(text("text")?),
        "reasoning" => Update::Reasoning,
        "tool_start" => Update::ToolStart {
            task_id: text("task_id")?,
            name: text("name")?,
            detail: text("detail"),
        },
        "tool_delta" | "tool_result" => Update::ToolOutput {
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
        "turn_end" => {
            // completed | cancelled | failed; a stop is not an error.
            let failed = text("status").as_deref() == Some("failed");
            Update::TurnEnd {
                error: failed.then(|| {
                    text("reason")
                        .or_else(|| text("text"))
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
