//! Native multi-provider subagent manager supporting `spawn`, `list`, `steer`,
//! `stop`, and `continue`, with isolated sessions, steering queues, and
//! optional JSON output schema validation.
use crate::{
    events::AgentEvent, provider_events::Stream, provider_models::RunOptions, providers::Provider,
    AppHandle,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

const MAX_CHILDREN: usize = 16;
const MAX_SUMMARY_CHARS: usize = 24_000;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChildSummary {
    pub id: String,
    pub provider: String,
    pub model: String,
    pub goal: String,
    pub status: String,
    pub resume_session_id: Option<String>,
    pub elapsed_ms: u64,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schema_valid: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub schema_errors: Vec<String>,
}

struct ChildRecord {
    id: String,
    workspace: PathBuf,
    provider: Provider,
    model: String,
    goal: String,
    status: String,
    resume_session_id: Option<String>,
    started: Instant,
    elapsed_ms: u64,
    summary: String,
    error: Option<String>,
    schema_valid: Option<bool>,
    schema_errors: Vec<String>,
    steer_queue: Vec<String>,
    cancel: Arc<AtomicBool>,
    child_pid: Option<u32>,
}

impl ChildRecord {
    fn to_summary(&self) -> ChildSummary {
        let elapsed_ms = if self.status == "running" {
            self.started.elapsed().as_millis() as u64
        } else {
            self.elapsed_ms
        };
        ChildSummary {
            id: self.id.clone(),
            provider: self.provider.label().to_string(),
            model: self.model.clone(),
            goal: self.goal.clone(),
            status: self.status.clone(),
            resume_session_id: self.resume_session_id.clone(),
            elapsed_ms,
            summary: self.summary.clone(),
            error: self.error.clone(),
            schema_valid: self.schema_valid,
            schema_errors: self.schema_errors.clone(),
        }
    }
}

#[derive(Default)]
pub struct SubagentState {
    children: Arc<Mutex<HashMap<String, ChildRecord>>>,
}

pub fn setup(app: &AppHandle) {
    app.manage(SubagentState::default());
}

fn parse_provider(raw: &str) -> Result<Provider, String> {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return Provider::ALL
            .into_iter()
            .find(|p| p.resolve().is_some())
            .ok_or_else(|| "No AI provider CLI is installed for subagent delegation.".to_string());
    }
    match lower.as_str() {
        "muse" => Ok(Provider::Muse),
        "codex" => Ok(Provider::Codex),
        "claude" => Ok(Provider::Claude),
        "hermes" => Ok(Provider::Hermes),
        "antigravity" | "agy" => Ok(Provider::Antigravity),
        "bonsai" | "bonsai-fast" => Ok(Provider::Bonsai),
        "opencode" => Ok(Provider::OpenCode),
        "subq" => Ok(Provider::SubQ),
        "mimo" => Ok(Provider::MiMo),
        "sillytavern" => Ok(Provider::SillyTavern),
        other => Err(format!("Unknown subagent provider '{other}'.")),
    }
}

/// Lightweight JSON Schema validator supporting `type`, `required`, and `properties`.
pub fn validate_output_schema(text: &str, schema: &Value) -> (bool, Vec<String>) {
    let trimmed = text.trim();
    // Extract JSON from ```json ... ``` fences if present.
    let candidate = if let Some(start) = trimmed.find("```json") {
        let rest = &trimmed[start + 7..];
        rest.find("```")
            .map(|end| rest[..end].trim())
            .unwrap_or(trimmed)
    } else if let Some(start) = trimmed.find('{') {
        if let Some(end) = trimmed.rfind('}') {
            &trimmed[start..=end]
        } else {
            trimmed
        }
    } else {
        trimmed
    };

    let parsed: Value = match serde_json::from_str(candidate) {
        Ok(v) => v,
        Err(e) => {
            return (false, vec![format!("Output is not valid JSON: {e}")]);
        }
    };

    let mut errors = Vec::new();
    validate_value(&parsed, schema, "$", &mut errors);
    (errors.is_empty(), errors)
}

fn validate_value(val: &Value, schema: &Value, path: &str, errors: &mut Vec<String>) {
    if let Some(expected) = schema.get("type").and_then(Value::as_str) {
        let ok = match expected {
            "object" => val.is_object(),
            "array" => val.is_array(),
            "string" => val.is_string(),
            "number" => val.is_number(),
            "integer" => val.is_i64() || val.is_u64(),
            "boolean" => val.is_boolean(),
            "null" => val.is_null(),
            _ => true,
        };
        if !ok {
            errors.push(format!("{path}: expected type '{expected}'"));
            return;
        }
    }
    if let Some(obj) = val.as_object() {
        if let Some(req) = schema.get("required").and_then(Value::as_array) {
            for field in req.iter().filter_map(Value::as_str) {
                if !obj.contains_key(field) {
                    errors.push(format!("{path}: missing required field '{field}'"));
                }
            }
        }
        if let Some(props) = schema.get("properties").and_then(Value::as_object) {
            for (k, prop_schema) in props {
                if let Some(field_val) = obj.get(k) {
                    validate_value(field_val, prop_schema, &format!("{path}.{k}"), errors);
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_one_child(
    children: Arc<Mutex<HashMap<String, ChildRecord>>>,
    id: String,
    workspace: PathBuf,
    provider: Provider,
    options: RunOptions,
    prompt_text: String,
    resume_session: String,
    output_schema: Option<Value>,
    timeout_secs: u64,
    cancel: Arc<AtomicBool>,
) -> ChildSummary {
    let started = Instant::now();
    let Some(exe) = provider.resolve() else {
        let err = provider.missing();
        return finish_child(
            &children,
            &id,
            "failed",
            None,
            String::new(),
            Some(err),
            started,
            None,
        );
    };

    let prompt_file = std::env::temp_dir().join(format!(
        "velum-subagent-{}-{}.txt",
        id,
        uuid::Uuid::new_v4().simple()
    ));
    let full_prompt = if let Some(schema) = &output_schema {
        format!(
            "{prompt_text}\n\nReturn ONLY a JSON value matching this schema:\n```json\n{}\n```",
            serde_json::to_string_pretty(schema).unwrap_or_default()
        )
    } else {
        prompt_text
    };
    if let Err(e) = std::fs::write(&prompt_file, provider.input(&full_prompt)) {
        return finish_child(
            &children,
            &id,
            "failed",
            None,
            String::new(),
            Some(format!("Could not stage subagent prompt: {e}")),
            started,
            None,
        );
    }

    let mut cmd = match crate::providers::exec_command(
        provider,
        &exe,
        &resume_session,
        &workspace,
        &prompt_file,
        true,
        &options,
    ) {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_file(&prompt_file);
            return finish_child(
                &children,
                &id,
                "failed",
                None,
                String::new(),
                Some(e),
                started,
                None,
            );
        }
    };
    cmd.env("VELUM_SWARM_DEPTH", "1");

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_file(&prompt_file);
            return finish_child(
                &children,
                &id,
                "failed",
                None,
                String::new(),
                Some(format!(
                    "Failed to start {} subagent: {e}",
                    provider.label()
                )),
                started,
                None,
            );
        }
    };

    if let Ok(mut map) = children.lock() {
        if let Some(rec) = map.get_mut(&id) {
            rec.child_pid = Some(child.id());
        }
    }

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let (tx, rx) = std::sync::mpsc::channel::<String>();
    if let Some(out) = stdout {
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
    }
    let stderr_buf = Arc::new(Mutex::new(String::new()));
    if let Some(err_pipe) = stderr {
        let stderr_buf = Arc::clone(&stderr_buf);
        std::thread::spawn(move || {
            for line in BufReader::new(err_pipe)
                .lines()
                .take(40)
                .map_while(Result::ok)
            {
                if let Ok(mut buf) = stderr_buf.lock() {
                    if buf.len() < 4096 {
                        buf.push_str(&line);
                        buf.push('\n');
                    }
                }
            }
        });
    }

    let mut stream = Stream::new(provider);
    let mut accumulated = String::new();
    let mut final_text: Option<String> = None;
    let mut err_msg: Option<String> = None;
    let deadline = Instant::now() + Duration::from_secs(timeout_secs.clamp(15, 600));
    let mut timed_out = false;
    let mut cancelled = false;

    loop {
        if cancel.load(Ordering::Relaxed) {
            cancelled = true;
            let _ = child.kill();
            break;
        }
        if Instant::now() >= deadline {
            timed_out = true;
            let _ = child.kill();
            break;
        }
        match rx.recv_timeout(Duration::from_millis(80)) {
            Ok(line) => {
                for ev in stream.fold_line(&line) {
                    match ev {
                        AgentEvent::AssistantDelta { text } => {
                            if accumulated.len() < MAX_SUMMARY_CHARS {
                                accumulated.push_str(&text);
                            }
                        }
                        AgentEvent::TurnEnd {
                            status,
                            text,
                            reason,
                        } => {
                            if let Some(t) = text {
                                final_text = Some(t);
                            }
                            if status != "completed" {
                                err_msg = reason;
                            }
                        }
                        _ => {}
                    }
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if let Ok(Some(_)) = child.try_wait() {
                    // Drain any remaining lines quickly.
                    while let Ok(line) = rx.try_recv() {
                        for ev in stream.fold_line(&line) {
                            if let AgentEvent::AssistantDelta { text } = ev {
                                if accumulated.len() < MAX_SUMMARY_CHARS {
                                    accumulated.push_str(&text);
                                }
                            } else if let AgentEvent::TurnEnd {
                                text,
                                reason,
                                status,
                            } = ev
                            {
                                if let Some(t) = text {
                                    final_text = Some(t);
                                }
                                if status != "completed" {
                                    err_msg = reason;
                                }
                            }
                        }
                    }
                    break;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    let exit_ok = child.wait().map(|s| s.success()).unwrap_or(false);
    let _ = std::fs::remove_file(&prompt_file);

    let summary = final_text
        .filter(|t| !t.trim().is_empty())
        .unwrap_or(accumulated);
    let summary: String = summary.chars().take(MAX_SUMMARY_CHARS).collect();
    let resume_id = stream
        .session_id
        .or_else(|| (!resume_session.is_empty()).then_some(resume_session));

    let (status, error) = if cancelled {
        ("stopped", Some("Subagent stopped by parent.".into()))
    } else if timed_out {
        (
            "timed_out",
            Some(format!("Subagent timed out after {timeout_secs}s.")),
        )
    } else if !exit_ok && err_msg.is_none() && summary.trim().is_empty() {
        let tail = stderr_buf
            .lock()
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        (
            "failed",
            Some(if tail.is_empty() {
                "Subagent process exited with an error.".into()
            } else {
                tail
            }),
        )
    } else if let Some(e) = err_msg {
        ("failed", Some(e))
    } else {
        ("completed", None)
    };

    finish_child(
        &children,
        &id,
        status,
        resume_id,
        summary,
        error,
        started,
        output_schema.as_ref(),
    )
}

#[allow(clippy::too_many_arguments)]
fn finish_child(
    children: &Arc<Mutex<HashMap<String, ChildRecord>>>,
    id: &str,
    status: &str,
    resume_id: Option<String>,
    summary: String,
    error: Option<String>,
    started: Instant,
    output_schema: Option<&Value>,
) -> ChildSummary {
    let (schema_valid, schema_errors) = match output_schema {
        Some(schema) if status == "completed" => {
            let (ok, errs) = validate_output_schema(&summary, schema);
            (Some(ok), errs)
        }
        _ => (None, Vec::new()),
    };
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let mut map = children
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(rec) = map.get_mut(id) {
        rec.status = status.into();
        rec.resume_session_id = resume_id;
        rec.elapsed_ms = elapsed_ms;
        rec.summary = summary;
        rec.error = error;
        rec.schema_valid = schema_valid;
        rec.schema_errors = schema_errors;
        rec.child_pid = None;
        return rec.to_summary();
    }
    ChildSummary {
        id: id.into(),
        provider: String::new(),
        model: String::new(),
        goal: String::new(),
        status: status.into(),
        resume_session_id: None,
        elapsed_ms,
        summary: String::new(),
        error,
        schema_valid,
        schema_errors: Vec::new(),
    }
}

impl SubagentState {
    pub fn list(&self) -> Value {
        let map = self
            .children
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut items: Vec<ChildSummary> = map.values().map(ChildRecord::to_summary).collect();
        items.sort_by(|a, b| a.id.cmp(&b.id));
        json!({ "subagents": items, "count": items.len() })
    }

    pub fn steer(&self, subagent_id: &str, message: &str) -> Result<Value, String> {
        let trimmed = message.trim();
        if trimmed.is_empty() {
            return Err("Steering message cannot be empty.".into());
        }
        let mut map = self
            .children
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let rec = map
            .get_mut(subagent_id)
            .ok_or_else(|| format!("Subagent '{subagent_id}' not found."))?;
        rec.steer_queue.push(trimmed.to_owned());
        Ok(json!({
            "subagent_id": subagent_id,
            "status": rec.status,
            "queued_steers": rec.steer_queue.len(),
            "note": if rec.status == "running" {
                "Course correction queued; will be applied if the child continues or restarts."
            } else {
                "Subagent already finished; call action='continue' to deliver this follow-up."
            }
        }))
    }

    pub fn stop(&self, subagent_id: &str) -> Result<Value, String> {
        let map = self
            .children
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let rec = map
            .get(subagent_id)
            .ok_or_else(|| format!("Subagent '{subagent_id}' not found."))?;
        rec.cancel.store(true, Ordering::Relaxed);
        Ok(json!({
            "subagent_id": subagent_id,
            "stopping": true,
            "status": rec.status,
        }))
    }

    /// Spawn one or more isolated subagents in parallel and join their results.
    pub fn spawn_batch(
        &self,
        workspace: &Path,
        tasks: &[Value],
        default_provider: &str,
        timeout_secs: u64,
    ) -> Result<Value, String> {
        if tasks.is_empty() {
            return Err("Provide at least one task in 'tasks'.".into());
        }
        if tasks.len() > 6 {
            return Err("At most 6 parallel subagents per spawn call.".into());
        }
        let mut handles = Vec::new();
        for task in tasks {
            let goal = task["goal"]
                .as_str()
                .or_else(|| task["task"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or("Each subagent task requires a non-empty 'goal'.")?
                .to_owned();
            let context = task["context"].as_str().unwrap_or("").trim().to_owned();
            let prov_str = task["provider"].as_str().unwrap_or(default_provider);
            let provider = parse_provider(prov_str)?;
            let options = RunOptions {
                model: task["model"].as_str().unwrap_or("").to_owned(),
                reasoning: task["effort"]
                    .as_str()
                    .or_else(|| task["reasoning"].as_str())
                    .unwrap_or("")
                    .to_owned(),
            };
            let output_schema = task.get("output_schema").filter(|v| v.is_object()).cloned();
            let id = format!("sub_{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
            let cancel = Arc::new(AtomicBool::new(false));
            {
                let mut map = self
                    .children
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if map.len() >= MAX_CHILDREN {
                    if let Some(oldest) = map
                        .values()
                        .find(|r| r.status != "running")
                        .map(|r| r.id.clone())
                    {
                        map.remove(&oldest);
                    }
                }
                map.insert(
                    id.clone(),
                    ChildRecord {
                        id: id.clone(),
                        workspace: workspace.to_path_buf(),
                        provider,
                        model: options.model.clone(),
                        goal: goal.clone(),
                        status: "running".into(),
                        resume_session_id: None,
                        started: Instant::now(),
                        elapsed_ms: 0,
                        summary: String::new(),
                        error: None,
                        schema_valid: None,
                        schema_errors: Vec::new(),
                        steer_queue: Vec::new(),
                        cancel: Arc::clone(&cancel),
                        child_pid: None,
                    },
                );
            }
            let prompt = if context.is_empty() {
                goal.clone()
            } else {
                format!("Context:\n{context}\n\nGoal:\n{goal}")
            };
            let children = Arc::clone(&self.children);
            let ws = workspace.to_path_buf();
            handles.push(std::thread::spawn(move || {
                run_one_child(
                    children,
                    id,
                    ws,
                    provider,
                    options,
                    prompt,
                    String::new(),
                    output_schema,
                    timeout_secs,
                    cancel,
                )
            }));
        }

        let mut results = Vec::new();
        for h in handles {
            if let Ok(summary) = h.join() {
                results.push(summary);
            }
        }
        Ok(json!({ "results": results }))
    }

    /// Resume a finished subagent with a follow-up instruction.
    pub fn continue_child(
        &self,
        subagent_id: &str,
        message: &str,
        timeout_secs: u64,
    ) -> Result<Value, String> {
        let trimmed = message.trim();
        if trimmed.is_empty() {
            return Err("Follow-up message cannot be empty.".into());
        }
        let (workspace, provider, model, resume, queued_steers, cancel) = {
            let mut map = self
                .children
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let rec = map
                .get_mut(subagent_id)
                .ok_or_else(|| format!("Subagent '{subagent_id}' not found."))?;
            if rec.status == "running" {
                return Err(format!(
                    "Subagent '{subagent_id}' is still running; use action='steer' or 'stop' first."
                ));
            }
            rec.status = "running".into();
            rec.started = Instant::now();
            rec.cancel = Arc::new(AtomicBool::new(false));
            let steers = std::mem::take(&mut rec.steer_queue);
            (
                rec.workspace.clone(),
                rec.provider,
                rec.model.clone(),
                rec.resume_session_id.clone().unwrap_or_default(),
                steers,
                Arc::clone(&rec.cancel),
            )
        };
        let prompt = if queued_steers.is_empty() {
            trimmed.to_owned()
        } else {
            format!(
                "Additional steering:\n{}\n\nFollow-up:\n{trimmed}",
                queued_steers.join("\n")
            )
        };
        let summary = run_one_child(
            Arc::clone(&self.children),
            subagent_id.to_owned(),
            workspace,
            provider,
            RunOptions {
                model,
                reasoning: String::new(),
            },
            prompt,
            resume,
            None,
            timeout_secs,
            cancel,
        );
        Ok(json!({ "result": summary }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_output_schema_including_fenced_json() {
        let schema = json!({
            "type": "object",
            "required": ["ok", "count"],
            "properties": {
                "ok": { "type": "boolean" },
                "count": { "type": "integer" }
            }
        });
        let (valid, errs) =
            validate_output_schema("```json\n{\"ok\": true, \"count\": 3}\n```", &schema);
        assert!(valid, "errors: {errs:?}");

        let (valid2, errs2) = validate_output_schema("{\"ok\": \"nope\"}", &schema);
        assert!(!valid2);
        assert_eq!(errs2.len(), 2);
    }
}
