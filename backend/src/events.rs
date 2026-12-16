//! Fold `muse exec --json` JSONL lines into UI-ready [`AgentEvent`]s.
//!
//! The `--json` stream uses a dotted `payload_type` vocabulary
//! (`turn.input.user`, `run.output.delta`, `task.lifecycle.*`, `tool.result`,
//! `todo.snapshot.updated`, `approval.*`, ...). Record shapes were captured
//! from real CLI 1.4.0 output; the fold stays tolerant — unknown types and
//! missing fields are skipped, never fatal — because the vocabulary evolves
//! faster than this app.
//!
//! Non-tool task progress (`task.lifecycle.started` / `.status`) folds into
//! fleeting [`AgentEvent::Activity`] detail so long model calls and reminder
//! wrap-up never look like a stuck spinner.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

/// Cap for bulky text (tool results, deltas) so one giant read can't flood
/// the event channel. The UI truncates display further.
const MAX_TEXT_CHARS: usize = 12_000;
const TRUNCATED_MARKER: &str = "\n…[truncated]";

/// Cap for one-line activity detail shown in the status bar / spinner.
const MAX_ACTIVITY_CHARS: usize = 120;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TodoItem {
    pub text: String,
    pub status: String,
}

/// One subscription usage window reported by a signed-in provider account,
/// such as Claude's five-hour and seven-day limits, Codex's primary/secondary
/// windows, or Antigravity's model-group quota buckets.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct LimitWindow {
    pub name: String,
    /// Fraction of the window already used (0.0–1.0), when reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub utilization: Option<f64>,
    /// Unix seconds when the window resets, when reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<i64>,
    /// Optional model group this limit applies to (e.g. "Gemini Models").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Optional window duration in minutes (e.g. 300 for 5h, 10080 for 7d).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_minutes: Option<u64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgentEvent {
    QueueState {
        queue: crate::message_queue::Snapshot,
        #[serde(default)]
        running: bool,
    },
    ProviderProgress {
        progress: crate::provider_progress::Progress,
    },
    Usage {
        #[serde(skip_serializing_if = "Option::is_none")]
        context: Option<crate::provider_usage::ContextUsage>,
        #[serde(skip_serializing_if = "Option::is_none")]
        turn: Option<crate::provider_usage::TurnUsage>,
    },
    UsageReset,
    TurnMetrics {
        measurement: crate::tool_bridge::Measurement,
    },
    BotIdentity {
        bot: crate::bots::Identity,
    },
    MemoryContext {
        titles: Vec<String>,
        #[serde(default)]
        reasons: Vec<String>,
        bytes: usize,
        budget_bytes: usize,
    },
    ContextPack {
        hash: String,
        bytes: usize,
        files: usize,
        cached: bool,
    },
    TurnStart {
        prompt: String,
        remote: bool,
        #[serde(default)]
        queued: bool,
    },
    UserMessage {
        text: String,
    },
    SteerInjected {
        text: String,
    },
    Artifact {
        card: crate::ui_bridge::ArtifactCard,
    },
    AssistantDelta {
        text: String,
    },
    TurnEnd {
        status: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    ToolStart {
        task_id: String,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    ToolPolicy {
        task_id: String,
        decision: String,
    },
    ToolDelta {
        task_id: String,
        text: String,
    },
    ToolEnd {
        task_id: String,
        status: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    ToolResult {
        #[serde(skip_serializing_if = "Option::is_none")]
        task_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        call_id: Option<String>,
        text: String,
    },
    /// Complete structured input for a tool card, reported after the
    /// provider finishes streaming it. `parent` names the subagent call that
    /// issued the tool, when it ran inside a subagent.
    ToolInput {
        task_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
        input: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent: Option<String>,
    },
    /// Streamed reasoning for one thinking block. Empty text announces a
    /// block whose content the provider keeps private.
    Reasoning {
        id: String,
        text: String,
    },
    /// Subscription usage for the signed-in provider account.
    RateLimit {
        status: String,
        windows: Vec<LimitWindow>,
    },
    Todos {
        items: Vec<TodoItem>,
    },
    Approval {
        status: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        tool: Option<String>,
        summary: String,
    },
    Notice {
        text: String,
    },
    /// Fleeting progress detail ("Thinking…", "opening model stream…").
    /// Shown in the running indicator; never persisted as a chat block.
    Activity {
        text: String,
    },
}

fn str_field(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// First present string among `keys`, searching `value` then its `event`
/// object (dotted records nest the body under `event`, some under `result`).
fn first_str(value: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(s) = str_field(value, key) {
            return Some(s);
        }
    }
    for nest in ["event", "result"] {
        if let Some(inner) = value.get(nest) {
            for key in keys {
                if let Some(s) = str_field(inner, key) {
                    return Some(s);
                }
            }
        }
    }
    None
}

fn truncate(mut text: String) -> String {
    if text.chars().count() > MAX_TEXT_CHARS {
        text = text.chars().take(MAX_TEXT_CHARS).collect();
        text.push_str(TRUNCATED_MARKER);
    }
    text
}

/// Transcript rendering never needs MCP image bytes. The original response
/// still goes directly to the provider; only derived UI/log events use this.
pub(crate) fn tool_output(value: &Value) -> String {
    fn summarize(value: &mut Value) {
        if value["type"] == "image" && value["data"].is_string() {
            let mime = value["mimeType"].as_str().unwrap_or("image").to_owned();
            *value = serde_json::json!({"type":"image","mimeType":mime,"delivery":"Image supplied to provider; binary data omitted from this transcript."});
            return;
        }
        match value {
            Value::Array(items) => items.iter_mut().for_each(summarize),
            Value::Object(object) => object.values_mut().for_each(summarize),
            _ => {}
        }
    }
    let mut display = value.clone();
    summarize(&mut display);
    display.to_string()
}

pub(crate) fn tool_text(text: String) -> String {
    if text.contains("\"image\"") && text.contains("\"data\"") {
        if let Ok(value) = serde_json::from_str::<Value>(&text) {
            return tool_output(&value);
        }
    }
    text
}

fn is_tool_kind(kind: &str) -> bool {
    kind.starts_with("tool.")
}

fn tool_name(kind: &str) -> String {
    kind.strip_prefix("tool.").unwrap_or(kind).to_owned()
}

fn truncate_activity(text: String) -> String {
    if text.chars().count() > MAX_ACTIVITY_CHARS {
        let mut short: String = text.chars().take(MAX_ACTIVITY_CHARS).collect();
        short.push('…');
        short
    } else {
        text
    }
}

/// Friendly one-line label for a started non-tool task. Tool tasks already
/// surface as cards; everything else would otherwise be a silent gap.
fn activity_label(kind: &str) -> String {
    if kind.starts_with("model.") {
        return "Thinking…".to_owned();
    }
    if let Some(rest) = kind.strip_prefix("reminder.") {
        let lower = rest.to_ascii_lowercase();
        if lower.contains("verify") {
            return "Verifying…".to_owned();
        }
        if lower.contains("skill") {
            return "Checking skills…".to_owned();
        }
        return prettify_kind(rest);
    }
    prettify_kind(kind)
}

fn prettify_kind(kind: &str) -> String {
    let last = kind.rsplit('.').next().unwrap_or(kind);
    let spaced: String = last
        .chars()
        .map(|c| if c == '_' || c == '-' { ' ' } else { c })
        .collect();
    let mut chars = spaced.chars();
    let titled = match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => "Working".to_owned(),
    };
    truncate_activity(format!("{titled}…"))
}

/// Join state across the lines of one turn: task kinds (to tell tool tasks
/// from model/reminder tasks at their terminal record) and `call_id` →
/// `task_id` (to attach `tool.result` records, which cite the call).
#[derive(Default)]
pub struct Fold {
    task_kinds: HashMap<String, String>,
    call_tasks: HashMap<String, String>,
}

impl Fold {
    fn remember_idempotency(&mut self, event: &Value, task_id: &str) {
        if let Some(key) = str_field(event, "idempotency_key") {
            if let Some(call_id) = key.strip_prefix("tool:") {
                self.call_tasks
                    .insert(call_id.to_owned(), task_id.to_owned());
            }
        }
    }

    fn task_id_of(&self, payload: &Value) -> Option<String> {
        first_str(payload, &["task_id", "taskId"])
    }

    /// Fold one `--json` output line into zero or more UI events.
    /// Garbage lines and unknown record types yield no events.
    pub fn fold_line(&mut self, line: &str) -> Vec<AgentEvent> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return Vec::new();
        }
        let record: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(_) => return Vec::new(),
        };
        let Some(record_type) = str_field(&record, "payload_type") else {
            return Vec::new();
        };
        let payload = record.get("payload").cloned().unwrap_or(Value::Null);
        match record_type.as_str() {
            "turn.input.user" => first_str(&payload, &["prompt", "displayText", "text"])
                .map(|text| AgentEvent::UserMessage { text })
                .into_iter()
                .collect(),
            "run.output.delta" => first_str(&payload, &["text", "delta"])
                .map(|text| AgentEvent::AssistantDelta { text })
                .into_iter()
                .collect(),
            "run.terminal.completed" | "run.terminal.failed" | "run.terminal.cancelled" => {
                let status = first_str(&payload, &["terminal"])
                    .unwrap_or_else(|| record_type["run.terminal.".len()..].to_owned());
                vec![AgentEvent::TurnEnd {
                    status,
                    text: first_str(&payload, &["text"]),
                    reason: first_str(&payload, &["reason"]),
                }]
            }
            "task.lifecycle.proposed" => {
                let event = payload.get("event").cloned().unwrap_or(Value::Null);
                let (Some(task_id), Some(kind)) =
                    (self.task_id_of(&payload), str_field(&event, "task_kind"))
                else {
                    return Vec::new();
                };
                self.task_kinds.insert(task_id.clone(), kind.clone());
                if is_tool_kind(&kind) {
                    vec![AgentEvent::ToolStart {
                        task_id,
                        name: tool_name(&kind),
                        detail: None,
                    }]
                } else {
                    Vec::new()
                }
            }
            "task.lifecycle.scheduled" => {
                let event = payload.get("event").cloned().unwrap_or(Value::Null);
                if let Some(task_id) = self.task_id_of(&payload) {
                    self.remember_idempotency(&event, &task_id);
                }
                Vec::new()
            }
            "task.lifecycle.side_effect_intent" => {
                let event = payload.get("event").cloned().unwrap_or(Value::Null);
                let Some(task_id) = self.task_id_of(&payload) else {
                    return Vec::new();
                };
                self.remember_idempotency(&event, &task_id);
                str_field(&event, "policy_decision")
                    .map(|decision| AgentEvent::ToolPolicy { task_id, decision })
                    .into_iter()
                    .collect()
            }
            "task.lifecycle.started" => {
                let Some(task_id) = self.task_id_of(&payload) else {
                    return Vec::new();
                };
                match self.task_kinds.get(&task_id) {
                    Some(kind) if !is_tool_kind(kind) => {
                        vec![AgentEvent::Activity {
                            text: activity_label(kind),
                        }]
                    }
                    _ => Vec::new(),
                }
            }
            "task.lifecycle.status" => {
                let event = payload.get("event").cloned().unwrap_or(Value::Null);
                if let Some(progress) = crate::provider_progress::muse(
                    &event["details"],
                    crate::provider_progress::now_ms(),
                ) {
                    return vec![
                        AgentEvent::Activity {
                            text: progress.message(),
                        },
                        AgentEvent::ProviderProgress { progress },
                    ];
                }
                str_field(&event, "message")
                    .map(|text| AgentEvent::Activity {
                        text: truncate_activity(text),
                    })
                    .into_iter()
                    .collect()
            }
            "task.lifecycle.tool_delta" => {
                let Some(task_id) = self.task_id_of(&payload) else {
                    return Vec::new();
                };
                first_str(&payload, &["text", "delta", "chunk"])
                    .map(|text| AgentEvent::ToolDelta {
                        task_id,
                        text: truncate(tool_text(text)),
                    })
                    .into_iter()
                    .collect()
            }
            "task.lifecycle.completed"
            | "task.lifecycle.failed"
            | "task.lifecycle.cancelled"
            | "task.lifecycle.rejected" => {
                let status = record_type["task.lifecycle.".len()..].to_owned();
                let Some(task_id) = self.task_id_of(&payload) else {
                    return Vec::new();
                };
                let reason = first_str(&payload, &["reason", "failureReason"]);
                let is_tool = self
                    .task_kinds
                    .get(&task_id)
                    .map(|k| is_tool_kind(k))
                    .unwrap_or(false);
                if is_tool {
                    vec![AgentEvent::ToolEnd {
                        task_id,
                        status,
                        reason,
                    }]
                } else if status == "failed" {
                    // A failed model/reminder task is worth surfacing; the
                    // turn often still completes around it.
                    let kind = self
                        .task_kinds
                        .get(&task_id)
                        .cloned()
                        .unwrap_or_else(|| "task".to_owned());
                    vec![AgentEvent::Notice {
                        text: match reason {
                            Some(r) => format!("{kind} failed: {r}"),
                            None => format!("{kind} failed"),
                        },
                    }]
                } else {
                    Vec::new()
                }
            }
            "tool.result" => {
                let call_id = first_str(&payload, &["call_id", "callId", "tool_call_id"]);
                let task_id = self.task_id_of(&payload).or_else(|| {
                    call_id
                        .as_ref()
                        .and_then(|c| self.call_tasks.get(c))
                        .cloned()
                });
                first_str(&payload, &["text", "output", "result", "chunk"])
                    .map(|text| AgentEvent::ToolResult {
                        task_id,
                        call_id,
                        text: truncate(tool_text(text)),
                    })
                    .into_iter()
                    .collect()
            }
            "todo.snapshot.updated" => {
                let items_value = payload
                    .get("event")
                    .and_then(|e| e.get("items"))
                    .or_else(|| payload.get("items"));
                match items_value.and_then(Value::as_array) {
                    Some(items) => vec![AgentEvent::Todos {
                        items: items
                            .iter()
                            .map(|item| TodoItem {
                                text: str_field(item, "text").unwrap_or_default(),
                                status: str_field(item, "status").unwrap_or_default(),
                            })
                            .collect(),
                    }],
                    None => Vec::new(),
                }
            }
            "approval.requested" | "approval.decided" | "approval.cancelled"
            | "approval.resolved" => {
                let status = record_type["approval.".len()..].to_owned();
                let tool = first_str(&payload, &["tool_name", "toolName", "tool"]);
                let summary = first_str(
                    &payload,
                    &[
                        "raw_command",
                        "rawCommand",
                        "raw_args",
                        "rawArgs",
                        "summary",
                        "text",
                    ],
                )
                .map(truncate)
                .unwrap_or_else(|| format!("approval {status}"));
                vec![AgentEvent::Approval {
                    status,
                    tool,
                    summary,
                }]
            }
            "user_shell.rejected" => first_str(&payload, &["reason", "text", "commandText"])
                .map(|text| AgentEvent::Notice {
                    text: format!("shell command rejected: {text}"),
                })
                .into_iter()
                .collect(),
            "user_shell.result" => first_str(&payload, &["text", "output", "result"])
                .map(|text| AgentEvent::ToolResult {
                    task_id: self.task_id_of(&payload),
                    call_id: None,
                    text: truncate(text),
                })
                .into_iter()
                .collect(),
            _ => Vec::new(),
        }
    }
}
