//! Translate provider streams into the same desktop and phone event vocabulary.
use crate::{
    events::{AgentEvent as Event, Fold, TodoItem},
    providers::Provider,
};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

pub struct Stream {
    provider: Provider,
    muse: Fold,
    text: HashMap<String, String>,
    tools: HashSet<String>,
    agy_last_tool: Option<(u64, Option<String>)>,
    agy_usage: HashMap<u64, crate::provider_usage::TurnUsage>,
    claude_msg_id: Option<String>,
    /// Claude tool calls whose one-line detail has already reached the card.
    claude_detailed: HashSet<String>,
    pub session_id: Option<String>,
    pub run_id: Option<String>,
}
fn text(value: &Value, key: &str) -> String {
    bounded(value[key].as_str().unwrap_or_default())
}
fn bounded(value: &str) -> String {
    let mut chars = value.chars();
    let mut result: String = chars.by_ref().take(100_000).collect();
    if chars.next().is_some() {
        result.push_str("\n…[truncated]");
    }
    result
}
fn error(value: &Value) -> Option<String> {
    (!value.is_null()).then(|| bounded(value.as_str().unwrap_or(&value.to_string())))
}
fn extract_antigravity_detail(tool_name: &Value, step: &Value, info: &Value) -> Option<String> {
    let name = tool_name.as_str().unwrap_or_default();
    let params = if info["parameters"].is_object() {
        &info["parameters"]
    } else if step["parameters"].is_object() {
        &step["parameters"]
    } else if step["args"].is_object() {
        &step["args"]
    } else {
        return None;
    };
    let str_key = |keys: &[&str]| -> Option<String> {
        keys.iter()
            .find_map(|k| params.get(*k).and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(bounded)
    };
    match name {
        "run_command" | "execute_command" | "powershell" | "bash" | "sh" | "cmd" => {
            str_key(&["CommandLine", "command", "toolSummary"])
        }
        "read_file"
        | "write_file"
        | "edit_file"
        | "inspect_file"
        | "delete_file"
        | "list_dir"
        | "list_directory"
        | "workspace_read_file"
        | "git_diff" => str_key(&["Path", "path", "file_path", "TargetFile"]),
        "grep_files" | "glob_files" | "workspace_list_search" => {
            str_key(&["pattern", "query", "q", "path", "Path"])
        }
        "search_web" | "web_search" | "workspace_search" | "vault_search" | "search"
        | "memory_search" => str_key(&["query", "q", "pattern"]),
        "web_fetch" | "browser_open" => str_key(&["url", "uri"]),
        "github_api" => str_key(&["endpoint", "repo", "url"]),
        "get_weather" => str_key(&["location", "city", "query"]),
        "memory_save" => str_key(&["title", "key", "topic"]),
        "run_python" => params
            .get("code")
            .and_then(Value::as_str)
            .and_then(|c| c.lines().map(str::trim).find(|l| !l.is_empty()))
            .map(bounded),
        "write_todos" => params
            .get("items")
            .and_then(Value::as_array)
            .map(|items| format!("{} steps", items.len())),
        "browser_action" | "native_input" => {
            let action = params
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let target = params
                .get("selector")
                .or_else(|| params.get("key"))
                .or_else(|| params.get("window_id"))
                .or_else(|| params.get("tab_id"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            match (action.is_empty(), target.is_empty()) {
                (false, false) => Some(bounded(&format!("{action} {target}"))),
                (false, true) => Some(bounded(action)),
                (true, false) => Some(bounded(target)),
                (true, true) => str_key(&["text", "expression"]),
            }
        }
        "browser_snapshot" | "browser_screenshot" | "native_screenshot" => {
            str_key(&["window_id", "tab_id", "title"])
        }
        "delegate_task" => {
            let prov = params
                .get("bot")
                .or_else(|| params.get("provider"))
                .and_then(Value::as_str)
                .unwrap_or("worker")
                .trim();
            let role = params
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if role.is_empty() {
                str_key(&["provider", "bot", "task"])
            } else {
                Some(bounded(&format!("{prov} · {role}")))
            }
        }
        "run_swarm" => {
            let title = params
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("Parallel swarm")
                .trim();
            let count = params
                .get("workers")
                .and_then(Value::as_array)
                .map(|w| w.len())
                .unwrap_or(0);
            Some(bounded(&format!("{count} workers · {title}")))
        }
        "swarm_board" => {
            let action = params
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("read")
                .trim();
            let sid = params
                .get("swarm_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if sid.is_empty() {
                Some(bounded(action))
            } else {
                Some(bounded(&format!("{action} {sid}")))
            }
        }
        _ => str_key(&[
            "toolSummary",
            "Path",
            "path",
            "file_path",
            "pattern",
            "query",
            "url",
            "location",
            "CommandLine",
            "command",
        ]),
    }
}
fn extract_antigravity_context(value: &Value) -> Option<crate::provider_usage::ContextUsage> {
    let used_tokens = value["used_tokens"].as_u64().filter(|n| *n > 0)?;
    Some(crate::provider_usage::ContextUsage {
        used_tokens,
        window_tokens: value["window_tokens"].as_u64().filter(|n| *n > 0),
        measured_at: chrono::Utc::now().timestamp_millis(),
        estimated: false,
    })
}
fn extract_antigravity_todos(items: &Value) -> Option<Vec<TodoItem>> {
    let arr = items.as_array()?;
    let list: Vec<TodoItem> = arr
        .iter()
        .take(100)
        .filter_map(|item| {
            let text = item["text"]
                .as_str()
                .or_else(|| item["content"].as_str())?
                .trim()
                .to_owned();
            if text.is_empty() {
                return None;
            }
            let status = item["status"].as_str().unwrap_or("pending").to_owned();
            Some(TodoItem { text, status })
        })
        .collect();
    Some(list)
}
fn extract_claude_detail(input: &Value) -> Option<String> {
    if !input.is_object() {
        return None;
    }
    [
        "command",
        "file_path",
        "path",
        "pattern",
        "query",
        "url",
        "description",
        "prompt",
    ]
    .iter()
    .find_map(|key| input.get(*key).and_then(Value::as_str))
    .map(|s| bounded(s.trim()))
}
fn claude_tool_content(content: &Value) -> String {
    if let Some(s) = content.as_str() {
        return s.to_owned();
    }
    content
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item["text"].as_str().or_else(|| item.as_str()))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}
/// Tool inputs can carry whole files. Cards and the session log need their
/// shape, not every byte, so long strings and collections are capped.
pub(crate) fn bounded_input(value: &Value) -> Value {
    const STRING_CHARS: usize = 16_000;
    fn walk(value: &Value, budget: &mut usize, depth: usize) -> Value {
        match value {
            Value::String(text) => {
                let keep = (*budget).min(STRING_CHARS);
                let mut chars = text.chars();
                let mut kept: String = chars.by_ref().take(keep).collect();
                *budget = budget.saturating_sub(kept.len());
                if chars.next().is_some() {
                    kept.push_str("\n…[truncated]");
                }
                Value::String(kept)
            }
            Value::Array(items) if depth < 8 => Value::Array(
                items
                    .iter()
                    .take(200)
                    .map(|item| walk(item, budget, depth + 1))
                    .collect(),
            ),
            Value::Object(fields) if depth < 8 => Value::Object(
                fields
                    .iter()
                    .take(100)
                    .map(|(key, item)| (key.clone(), walk(item, budget, depth + 1)))
                    .collect(),
            ),
            Value::Array(_) | Value::Object(_) => Value::Null,
            other => other.clone(),
        }
    }
    walk(value, &mut 64_000, 0)
}
/// Claude subscription windows (five-hour, weekly) from `rate_limit_event`.
fn claude_rate_limit(info: &Value) -> Option<Event> {
    let status = info["status"].as_str()?.to_owned();
    let window = |name: &str, value: &Value| {
        let lower = name.to_ascii_lowercase();
        let window_minutes = if lower.contains("five") || lower.contains("5h") {
            Some(300)
        } else if lower.contains("seven") || lower.contains("week") || lower.contains("7d") {
            Some(10_080)
        } else {
            None
        };
        crate::events::LimitWindow {
            name: name.into(),
            utilization: value["utilization"]
                .as_f64()
                .filter(|used| used.is_finite() && *used >= 0.0),
            resets_at: value["resetsAt"].as_i64().filter(|at| *at > 0),
            group: None,
            window_minutes,
        }
    };
    let mut windows: Vec<_> = info["unifiedWindows"]
        .as_object()
        .into_iter()
        .flatten()
        .take(8)
        .map(|(name, value)| window(name, value))
        .collect();
    if windows.is_empty() {
        windows.push(window(
            info["rateLimitType"].as_str().unwrap_or("usage"),
            info,
        ));
    }
    Some(Event::RateLimit { status, windows })
}
fn end(status: &str, response: Option<String>, reason: Option<String>) -> Event {
    Event::TurnEnd {
        status: status.into(),
        text: response.filter(|s| !s.is_empty()),
        reason: reason.filter(|s| !s.is_empty()),
    }
}

mod stream;
