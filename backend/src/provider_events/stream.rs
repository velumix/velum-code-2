use super::*;

impl Stream {
    pub fn new(provider: Provider) -> Self {
        Self {
            provider,
            muse: Fold::default(),
            text: HashMap::new(),
            tools: HashSet::new(),
            agy_last_tool: None,
            agy_usage: HashMap::new(),
            claude_msg_id: None,
            claude_detailed: HashSet::new(),
            session_id: None,
            run_id: None,
        }
    }
    fn remember(&mut self, value: &Value) {
        if let Some(id) = value.as_str().filter(|id| {
            // Muse/Codex use UUID session ids; OpenCode uses `ses_…`; Hermes uses
            // timestamped ids (`20261213_143052_a1b2c3`) or alphanumeric/underscore tokens.
            uuid::Uuid::parse_str(id).is_ok()
                || id.starts_with("ses_")
                || (self.provider == Provider::Hermes
                    && !id.is_empty()
                    && id.len() <= 160
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
        }) {
            self.session_id = Some(id.into());
        }
    }
    fn append(&mut self, id: &str, full: String) -> String {
        let previous = self.text.entry(id.into()).or_default();
        let addition = full
            .strip_prefix(previous.as_str())
            .unwrap_or(if previous.is_empty() { &full } else { "" })
            .to_owned();
        *previous = full;
        addition
    }
    pub fn fold_line(&mut self, line: &str) -> Vec<Event> {
        if self.provider == Provider::Muse {
            if let Ok(value) = serde_json::from_str::<Value>(line) {
                let payload = &value["payload"];
                if self.run_id.is_none()
                    && value["payload_type"] == "run.lifecycle.started"
                    && value["stream"]["kind"] == "session"
                    && payload["run_stream"]["kind"] == "run"
                    && payload["command_id"] == payload["run_stream"]["id"]
                {
                    if let Some(id) = payload["command_id"]
                        .as_str()
                        .filter(|id| uuid::Uuid::parse_str(id).is_ok())
                    {
                        self.run_id = Some(id.into());
                    }
                }
            }
            return self.muse.fold_line(line);
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            return vec![];
        };
        self.fold_value(value)
    }
    /// Fold one already parsed record from a JSON provider stream.
    pub fn fold_value(&mut self, value: Value) -> Vec<Event> {
        match self.provider {
            Provider::Codex => self.codex(value),
            Provider::Claude => self.claude(value),
            Provider::Hermes => self.hermes(value),
            Provider::Antigravity | Provider::Bonsai => self.antigravity(value),
            Provider::OpenCode | Provider::SubQ | Provider::MiMo | Provider::SillyTavern => {
                self.opencode(value)
            }
            Provider::Muse => self.muse.fold_line(&value.to_string()),
        }
    }
    /// Some Agy runs omit the structured tool error and only report a
    /// headless denial on stderr. Correct only the latest command without
    /// result evidence; never relabel a completed, evidenced operation.
    pub fn permission_denied(&mut self) -> Vec<Event> {
        self.agy_last_tool
            .as_mut()
            .and_then(|(_, id)| id.take())
            .map(|task_id| Event::ToolEnd {
                task_id,
                status: "blocked".into(),
                reason: Some(
                    "Antigravity's headless permission policy rejected this command.".into(),
                ),
            })
            .into_iter()
            .collect()
    }
    fn codex(&mut self, value: Value) -> Vec<Event> {
        match value["type"].as_str().unwrap_or_default() {
            "thread.started" => {
                self.remember(&value["thread_id"]);
                vec![]
            }
            "turn.started" => vec![Event::Activity {
                text: "Thinking…".into(),
            }],
            "turn.completed" => {
                let mut events = Vec::new();
                if let Some(turn) = crate::provider_usage::codex_turn(&value["usage"]) {
                    events.push(Event::Usage {
                        context: None,
                        turn: Some(turn),
                    });
                }
                events.push(end("completed", None, None));
                events
            }
            "turn.failed" => vec![end("failed", None, Some(text(&value["error"], "message")))],
            "error" => vec![Event::Notice {
                text: text(&value, "message"),
            }],
            "item.started" | "item.updated" | "item.completed" => {
                let item = &value["item"];
                let id = text(item, "id");
                let kind = item["type"].as_str().unwrap_or_default();
                let completed = value["type"] == "item.completed";
                if kind == "agent_message" {
                    let delta = self.append(&id, text(item, "text"));
                    return if delta.is_empty() {
                        vec![]
                    } else {
                        vec![Event::AssistantDelta { text: delta }]
                    };
                }
                if kind == "reasoning" {
                    return vec![Event::Activity {
                        text: "Thinking…".into(),
                    }];
                }
                if kind == "todo_list" {
                    return vec![Event::Todos {
                        items: item["items"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .take(100)
                            .map(|todo| TodoItem {
                                text: text(todo, "text"),
                                status: if todo["completed"] == true {
                                    "completed"
                                } else {
                                    "pending"
                                }
                                .into(),
                            })
                            .collect(),
                    }];
                }
                if !matches!(
                    kind,
                    "command_execution" | "file_change" | "mcp_tool_call" | "web_search"
                ) {
                    return vec![];
                }
                let mut events = vec![];
                if self.tools.insert(id.clone()) {
                    let detail = match kind {
                        "command_execution" => text(item, "command"),
                        "web_search" => text(item, "query"),
                        "mcp_tool_call" => text(item, "tool"),
                        _ => String::new(),
                    };
                    events.push(Event::ToolStart {
                        task_id: id.clone(),
                        name: match kind {
                            "command_execution" => "Shell",
                            "file_change" => "File changes",
                            "web_search" => "Web search",
                            _ => "MCP tool",
                        }
                        .into(),
                        detail: if detail.is_empty() {
                            None
                        } else {
                            Some(detail.clone())
                        },
                    });
                    if !detail.is_empty() {
                        events.push(Event::ToolDelta {
                            task_id: id.clone(),
                            text: format!("{detail}\n"),
                        });
                    }
                }
                let output = self.append(&format!("tool-{id}"), text(item, "aggregated_output"));
                if !output.is_empty() {
                    events.push(Event::ToolDelta {
                        task_id: id.clone(),
                        text: output,
                    });
                }
                if completed {
                    let shell_error = (kind == "command_execution"
                        && crate::workspace_access::powershell_error(
                            item["aggregated_output"].as_str().unwrap_or(""),
                        ))
                    .then(|| {
                        crate::workspace_access::failure(
                            item["aggregated_output"].as_str().unwrap_or(""),
                        )
                    })
                    .flatten();
                    let status = if item["status"] == "declined"
                        || shell_error
                            .is_some_and(|(s, _, _)| s == crate::workspace_access::Status::Blocked)
                    {
                        "blocked"
                    } else if item["status"] == "failed"
                        || shell_error.is_some()
                        || item["exit_code"].as_i64().is_some_and(|n| n != 0)
                    {
                        "failed"
                    } else {
                        "completed"
                    };
                    if kind == "file_change" || kind == "mcp_tool_call" {
                        let output = if kind == "file_change" {
                            &item["changes"]
                        } else {
                            &item["result"]
                        };
                        if !output.is_null() {
                            events.push(Event::ToolResult {
                                task_id: Some(id.clone()),
                                call_id: None,
                                text: bounded(&crate::events::tool_output(output)),
                            });
                        }
                    }
                    events.push(Event::ToolEnd {
                        task_id: id,
                        status: status.into(),
                        reason: error(&item["error"])
                            .or_else(|| shell_error.map(|(_, detail, _)| detail.into())),
                    });
                }
                events
            }
            _ => vec![],
        }
    }
    fn claude(&mut self, value: Value) -> Vec<Event> {
        self.remember(&value["session_id"]);
        // Subagent records keep their tools nested and never join the answer.
        let parent = value["parent_tool_use_id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .map(str::to_owned);
        match value["type"].as_str().unwrap_or_default() {
            "system" => match value["subtype"].as_str().unwrap_or_default() {
                "init" => vec![Event::Activity {
                    text: "Thinking…".into(),
                }],
                "api_retry" => crate::provider_progress::claude_retry(
                    &value,
                    crate::provider_progress::now_ms(),
                )
                .map(|progress| vec![Event::ProviderProgress { progress }])
                .unwrap_or_default(),
                "status" if value["status"] == "compacting" => vec![Event::Activity {
                    text: "Compacting context…".into(),
                }],
                "session_state_changed" if value["state"] == "requires_action" => {
                    vec![Event::Activity {
                        text: "Waiting for your response…".into(),
                    }]
                }
                _ => vec![],
            },
            "rate_limit_event" => claude_rate_limit(&value["rate_limit_info"])
                .into_iter()
                .collect(),
            "stream_event" if parent.is_none() => {
                let ev = &value["event"];
                let block_id = || {
                    format!(
                        "{}:{}",
                        self.claude_msg_id.as_deref().unwrap_or("current"),
                        ev["index"].as_u64().unwrap_or_default()
                    )
                };
                match ev["type"].as_str().unwrap_or_default() {
                    "message_start" => {
                        self.claude_msg_id = ev["message"]["id"].as_str().map(str::to_owned);
                        vec![]
                    }
                    "content_block_start" => {
                        match ev["content_block"]["type"].as_str().unwrap_or_default() {
                            "thinking" | "redacted_thinking" => vec![
                                Event::Activity {
                                    text: "Thinking…".into(),
                                },
                                Event::Reasoning {
                                    id: block_id(),
                                    text: String::new(),
                                },
                            ],
                            // Open the card while a large input (a file write)
                            // is still streaming; its input arrives with the
                            // completed assistant record.
                            "tool_use" => {
                                let block = &ev["content_block"];
                                match block["id"].as_str().filter(|id| !id.is_empty()) {
                                    Some(id) if self.tools.insert(id.to_owned()) => {
                                        vec![Event::ToolStart {
                                            task_id: id.to_owned(),
                                            name: text(block, "name"),
                                            detail: None,
                                        }]
                                    }
                                    _ => vec![],
                                }
                            }
                            _ => vec![],
                        }
                    }
                    "content_block_delta" => match ev["delta"]["type"].as_str().unwrap_or_default()
                    {
                        "text_delta" => {
                            let delta = text(&ev["delta"], "text");
                            if delta.is_empty() {
                                return vec![];
                            }
                            let key = format!(
                                "claude-msg:{}",
                                self.claude_msg_id.as_deref().unwrap_or("current")
                            );
                            self.text.entry(key).or_default().push_str(&delta);
                            vec![Event::AssistantDelta { text: delta }]
                        }
                        "thinking_delta" => {
                            let delta = text(&ev["delta"], "thinking");
                            if delta.is_empty() {
                                return vec![];
                            }
                            vec![Event::Reasoning {
                                id: block_id(),
                                text: delta,
                            }]
                        }
                        _ => vec![],
                    },
                    _ => vec![],
                }
            }
            "assistant" => {
                let msg = &value["message"];
                let msg_id = msg["id"].as_str().unwrap_or("current").to_owned();
                let mut events = vec![];
                let mut full_text = String::new();
                if let Some(blocks) = msg["content"].as_array() {
                    for block in blocks {
                        match block["type"].as_str().unwrap_or_default() {
                            "text" if parent.is_none() => {
                                full_text.push_str(block["text"].as_str().unwrap_or_default());
                            }
                            "tool_use" => {
                                let name = text(block, "name");
                                if name == "TodoWrite" && parent.is_none() {
                                    if let Some(items) = block["input"]["todos"].as_array() {
                                        let todos = items
                                            .iter()
                                            .filter_map(|item| {
                                                let text = item["content"]
                                                    .as_str()
                                                    .or_else(|| item["text"].as_str())?
                                                    .to_owned();
                                                let status = item["status"]
                                                    .as_str()
                                                    .unwrap_or("pending")
                                                    .to_owned();
                                                Some(crate::events::TodoItem { text, status })
                                            })
                                            .collect::<Vec<_>>();
                                        events.push(Event::Todos { items: todos });
                                    }
                                }
                                let Some(id) = block["id"]
                                    .as_str()
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_owned)
                                else {
                                    continue;
                                };
                                let detail = extract_claude_detail(&block["input"]);
                                if self.tools.insert(id.clone()) {
                                    events.push(Event::ToolStart {
                                        task_id: id.clone(),
                                        name,
                                        detail: detail.clone(),
                                    });
                                }
                                // Repeated records for one call carry the same
                                // input; the card keeps the latest copy.
                                events.push(Event::ToolInput {
                                    task_id: id.clone(),
                                    detail: detail.clone(),
                                    input: bounded_input(&block["input"]),
                                    parent: parent.clone(),
                                });
                                if let Some(d) = detail.filter(|s| !s.is_empty()) {
                                    if self.claude_detailed.insert(id.clone()) {
                                        events.push(Event::ToolDelta {
                                            task_id: id,
                                            text: format!("{d}\n"),
                                        });
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                if !full_text.is_empty() {
                    let addition =
                        self.append(&format!("claude-msg:{msg_id}"), bounded(&full_text));
                    if !addition.is_empty() {
                        events.push(Event::AssistantDelta { text: addition });
                    }
                }
                events
            }
            "user" => {
                let mut events = vec![];
                if let Some(blocks) = value["message"]["content"].as_array() {
                    for block in blocks {
                        if block["type"] != "tool_result" {
                            continue;
                        }
                        let Some(id) = block["tool_use_id"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                        else {
                            continue;
                        };
                        let output = claude_tool_content(&block["content"]);
                        let is_error = block["is_error"].as_bool().unwrap_or(false);
                        let shell_failure =
                            if is_error || crate::workspace_access::powershell_error(&output) {
                                crate::workspace_access::failure(&output)
                            } else {
                                None
                            };
                        let status = if shell_failure
                            .is_some_and(|(s, _, _)| s == crate::workspace_access::Status::Blocked)
                        {
                            "blocked"
                        } else if is_error || shell_failure.is_some() {
                            "failed"
                        } else {
                            "completed"
                        };
                        if !output.is_empty() {
                            events.push(Event::ToolDelta {
                                task_id: id.clone(),
                                text: bounded(&crate::events::tool_text(output.clone())),
                            });
                        }
                        events.push(Event::ToolEnd {
                            task_id: id,
                            status: status.into(),
                            reason: shell_failure.map(|(_, detail, _)| detail.into()).or_else(
                                || {
                                    (status != "completed" && !output.is_empty())
                                        .then(|| bounded(&output))
                                },
                            ),
                        });
                    }
                }
                events
            }
            "result" => {
                let is_error = value["is_error"].as_bool().unwrap_or(false);
                let subtype = value["subtype"].as_str().unwrap_or_default();
                let denied = value["permission_denials"]
                    .as_array()
                    .is_some_and(|a| !a.is_empty());
                let status = if denied {
                    "blocked"
                } else if is_error || subtype.starts_with("error") {
                    "failed"
                } else {
                    "completed"
                };
                let resp_text = text(&value, "result");
                let error_text = value["errors"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str())
                            .collect::<Vec<_>>()
                            .join("; ")
                    })
                    .filter(|s| !s.is_empty());
                let reason = if status == "blocked" {
                    Some("Claude denied a tool under the current permissions. Review permissions in Terminal or enable Full auto if appropriate, then retry.".into())
                } else if status == "failed" {
                    error_text
                        .or_else(|| (!resp_text.is_empty()).then(|| resp_text.clone()))
                        .map(|raw| {
                            let lower = raw.to_ascii_lowercase();
                            let auth_expired = lower.contains("failed to authenticate")
                                || lower.contains("oauth")
                                || lower.contains("not logged in")
                                || lower.contains("authentication_error")
                                || lower.contains("session expired");
                            if auth_expired && !lower.contains("providers") {
                                format!(
                                    "{raw} Open Providers to reconnect Claude on your desktop, then retry."
                                )
                            } else {
                                raw
                            }
                        })
                } else {
                    None
                };
                let mut events = vec![];
                if let Some(turn) = crate::provider_usage::claude_turn(&value) {
                    events.push(Event::Usage {
                        context: None,
                        turn: Some(turn),
                    });
                }
                let final_text = (status != "failed").then_some(resp_text);
                events.push(end(status, final_text, reason));
                events
            }
            _ => vec![],
        }
    }
    /// `opencode run --format json`: step_start / text / tool_use /
    /// step_finish(records carry `sessionID` + `part`).
    fn opencode(&mut self, value: Value) -> Vec<Event> {
        self.remember(&value["sessionID"]);
        let part = &value["part"];
        match value["type"].as_str().unwrap_or_default() {
            "step_start" => vec![Event::Activity {
                text: "Thinking…".into(),
            }],
            "text" => {
                let full = text(part, "text");
                let addition = self.append(&text(part, "id"), full);
                if addition.is_empty() {
                    vec![]
                } else {
                    vec![Event::AssistantDelta { text: addition }]
                }
            }
            "tool_use" => {
                let task_id = text(part, "id");
                let name = text(part, "tool");
                let state = &part["state"];
                let detail = text(state, "title");
                let detail = (!detail.is_empty()).then_some(detail);
                let mut events = vec![Event::ToolStart {
                    task_id: task_id.clone(),
                    name,
                    detail,
                }];
                let output = state["output"].as_str().unwrap_or_default().to_string();
                if !output.is_empty() {
                    events.push(Event::ToolResult {
                        task_id: Some(task_id.clone()),
                        call_id: None,
                        text: bounded(&crate::events::tool_output(&serde_json::json!(output))),
                    });
                }
                let status = state["status"].as_str().unwrap_or("completed").to_string();
                events.push(Event::ToolEnd {
                    task_id,
                    status: if status.is_empty() {
                        "completed".into()
                    } else {
                        status
                    },
                    reason: None,
                });
                events
            }
            "step_finish" => {
                let usage = crate::provider_usage::opencode_step(part);
                let mut events = vec![];
                if let Some(turn) = usage {
                    events.push(Event::Usage {
                        context: None,
                        turn: Some(turn),
                    });
                }
                if part["reason"] == "stop" {
                    events.push(end("completed", None, None));
                } else if part["reason"] != "tool-calls" && !part["reason"].is_null() {
                    events.push(end(
                        "failed",
                        None,
                        Some(format!(
                            "{} step ended with reason {:?}.",
                            self.provider.label(),
                            part["reason"].as_str().unwrap_or("unknown")
                        )),
                    ));
                }
                events
            }
            "error" => {
                // OpenCode puts the text at `error.message`; API errors
                // (e.g. MiMo's 401) nest it under `error.data.message`.
                let error = &value["error"];
                let mut message = text(error, "message");
                if message.is_empty() {
                    message = text(&error["data"], "message");
                }
                if message.is_empty() {
                    message = text(error, "name");
                }
                vec![end(
                    "failed",
                    None,
                    Some(format!("{}: {message}", self.provider.label())),
                )]
            }
            _ => vec![],
        }
    }
    fn antigravity(&mut self, value: Value) -> Vec<Event> {
        match value["event"].as_str().unwrap_or_default() {
            "init" => {
                self.remember(&value["conversation_id"]);
                vec![Event::Activity {
                    text: "Thinking…".into(),
                }]
            }
            "result" => {
                let result = &value["result"];
                self.remember(&result["conversation_id"]);
                let mut status = match result["status"].as_str() {
                    Some("SUCCESS")
                        if result["denied_actions"]
                            .as_array()
                            .is_some_and(|actions| !actions.is_empty()) =>
                    {
                        "blocked"
                    }
                    Some("SUCCESS") => "completed",
                    Some("CANCELED" | "INTERRUPTED") => "cancelled",
                    _ => "failed",
                };
                let resp_text = text(result, "response");
                let mut reason = if status == "blocked" {
                    Some("Antigravity denied a tool under the current permissions. Review the command with /permissions in Terminal, or add a scoped rule such as \"command(...)\" under permissions.allow in ~/.gemini/antigravity-cli/settings.json; allow only what is needed, then retry.".into())
                } else {
                    error(&result["error"])
                };
                if status == "failed"
                    && reason
                        .as_deref()
                        .is_some_and(|e| e.contains("Function call is empty"))
                {
                    if !resp_text.is_empty() {
                        status = "completed";
                        reason = None;
                    } else {
                        reason = Some("Antigravity completed its turn without visible text. Please send a follow-up message to continue.".into());
                    }
                }
                let mut events = if status == "blocked"
                    && result["denied_actions"]
                        .as_array()
                        .is_some_and(|actions| actions.iter().any(|a| a["action"] == "command"))
                {
                    self.permission_denied()
                } else {
                    vec![]
                };
                // Per-step counts belong to this invocation. Result usage may
                // be cumulative when a conversation is resumed.
                let usage = self.agy_total().or_else(|| {
                    (result["num_turns"] == 1)
                        .then(|| crate::provider_usage::antigravity_step(&result["usage"]))
                        .flatten()
                });
                let context = extract_antigravity_context(&result["context"]);
                if usage.is_some() || context.is_some() {
                    events.push(Event::Usage {
                        context,
                        turn: usage,
                    });
                }
                events.push(end(status, Some(resp_text), reason));
                events
            }
            "step_update" => {
                let step = &value["step_update"];
                self.remember(&step["conversation_id"]);
                let mut events = vec![];
                let context = extract_antigravity_context(&step["context"]);
                if let Some((index, usage)) = step["step_index"]
                    .as_u64()
                    .zip(crate::provider_usage::antigravity_step(&step["usage"]))
                {
                    if self.agy_usage.len() < 100_000 && self.agy_usage.get(&index) != Some(&usage)
                    {
                        self.agy_usage.insert(index, usage);
                        events.push(Event::Usage {
                            context: context.clone(),
                            turn: self.agy_total(),
                        });
                    } else if context.is_some() {
                        events.push(Event::Usage {
                            context,
                            turn: None,
                        });
                    }
                } else if context.is_some() {
                    events.push(Event::Usage {
                        context,
                        turn: None,
                    });
                }
                if step["step_type"] == "thinking" {
                    let delta = step["thinking_delta"]
                        .as_str()
                        .or_else(|| step["thought"].as_str())
                        .or_else(|| step["text_delta"].as_str())
                        .unwrap_or_default();
                    if !delta.is_empty() {
                        let think_idx = step["step_index"].as_u64().unwrap_or(0);
                        events.push(Event::Activity {
                            text: "Thinking…".into(),
                        });
                        events.push(Event::Reasoning {
                            id: format!("agy-think-{think_idx}"),
                            text: bounded(delta),
                        });
                    }
                    return events;
                }
                if step["step_type"] == "agent_response" {
                    let delta = text(step, "text_delta");
                    if !delta.is_empty() {
                        events.push(Event::AssistantDelta { text: delta });
                    }
                    return events;
                }
                if step["step_type"] != "tool" {
                    return events;
                }
                let Some(index) = step["step_index"].as_u64() else {
                    return events;
                };
                let id = format!("agy-{index}");
                let info = &step["tool_info"];
                let params = if info["parameters"].is_object() {
                    Some(&info["parameters"])
                } else if step["parameters"].is_object() {
                    Some(&step["parameters"])
                } else if step["args"].is_object() {
                    Some(&step["args"])
                } else {
                    None
                };
                let detail = extract_antigravity_detail(&step["tool_name"], step, info);
                if self.tools.insert(id.clone()) {
                    events.push(Event::ToolStart {
                        task_id: id.clone(),
                        name: text(step, "tool_name"),
                        detail: detail.clone(),
                    });
                    if let Some(p) = params {
                        events.push(Event::ToolInput {
                            task_id: id.clone(),
                            detail,
                            input: bounded_input(p),
                            parent: None,
                        });
                    }
                }
                if let Some(todos) = extract_antigravity_todos(&step["todos"]).or_else(|| {
                    (step["tool_name"] == "write_todos")
                        .then(|| params.and_then(|p| extract_antigravity_todos(&p["items"])))
                        .flatten()
                }) {
                    events.push(Event::Todos { items: todos });
                }
                let output = info["output"]
                    .as_str()
                    .map(|output| {
                        self.append(&id, bounded(&crate::events::tool_text(output.to_owned())))
                    })
                    .unwrap_or_default();
                if self
                    .agy_last_tool
                    .as_ref()
                    .is_none_or(|(last, _)| index >= *last)
                {
                    let unconfirmed = step["tool_name"] == "run_command"
                        && info["error"].is_null()
                        && self.text.get(&id).is_none_or(String::is_empty);
                    self.agy_last_tool = Some((index, unconfirmed.then(|| id.clone())));
                }
                if !output.is_empty() {
                    events.push(Event::ToolDelta {
                        task_id: id.clone(),
                        text: output,
                    });
                }
                if matches!(step["state"].as_str(), Some("DONE" | "ERROR")) {
                    let reason = error(&info["error"]);
                    let policy_blocked = reason
                        .as_deref()
                        .and_then(crate::workspace_access::failure)
                        .is_some_and(|(status, _, _)| {
                            status == crate::workspace_access::Status::Blocked
                        });
                    events.push(Event::ToolEnd {
                        task_id: id,
                        status: if policy_blocked {
                            "blocked"
                        } else if step["state"] == "ERROR" || reason.is_some() {
                            "failed"
                        } else {
                            "completed"
                        }
                        .into(),
                        reason,
                    });
                }
                events
            }
            _ => vec![],
        }
    }
    fn agy_total(&self) -> Option<crate::provider_usage::TurnUsage> {
        self.agy_usage
            .values()
            .cloned()
            .reduce(|total, usage| total.add(&usage))
    }

    /// Fold one JSONL event from `hermes chat --format stream-json`.
    fn hermes(&mut self, value: Value) -> Vec<Event> {
        match value["type"].as_str().unwrap_or_default() {
            "system" => {
                self.remember(&value["session_id"]);
                let model = value["model"].as_str().unwrap_or_default();
                if model.is_empty() {
                    vec![]
                } else {
                    vec![Event::Activity {
                        text: format!("Hermes ({model})…"),
                    }]
                }
            }
            "text" => {
                let delta = text(&value, "text");
                if delta.is_empty() {
                    vec![]
                } else {
                    vec![Event::AssistantDelta { text: delta }]
                }
            }
            "tool_use" => {
                let name = text(&value, "name");
                let call_id = value["tool_call_id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("hermes-tool-{}", self.tools.len() + 1));
                let input = &value["input"];
                let detail = extract_antigravity_detail(
                    &value["name"],
                    &serde_json::json!({"args": input}),
                    &serde_json::json!({"parameters": input}),
                );
                let mut events = Vec::new();
                if self.tools.insert(call_id.clone()) {
                    events.push(Event::ToolStart {
                        task_id: call_id.clone(),
                        name,
                        detail: detail.clone(),
                    });
                    if input.is_object() {
                        events.push(Event::ToolInput {
                            task_id: call_id,
                            detail,
                            input: bounded_input(input),
                            parent: None,
                        });
                    }
                }
                events
            }
            "tool_result" => {
                let call_id = value["tool_call_id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("hermes-tool-{}", self.tools.len().max(1)));
                let output = bounded(value["output"].as_str().unwrap_or_default());
                let is_error = value["is_error"].as_bool().unwrap_or(false);
                let mut events = Vec::new();
                if !output.is_empty() {
                    events.push(Event::ToolDelta {
                        task_id: call_id.clone(),
                        text: output.clone(),
                    });
                }
                events.push(Event::ToolEnd {
                    task_id: call_id,
                    status: if is_error { "failed" } else { "completed" }.into(),
                    reason: is_error.then_some(output),
                });
                events
            }
            "result" => {
                self.remember(&value["session_id"]);
                let mut events = Vec::new();
                let tokens = &value["tokens"];
                if tokens.is_object() {
                    let input_tokens = tokens["input"].as_u64();
                    let output_tokens = tokens["output"].as_u64();
                    let cached_input_tokens = tokens["cache_read"].as_u64();
                    let elapsed_ms = value["duration_ms"].as_u64();
                    if input_tokens.is_some() || output_tokens.is_some() {
                        events.push(Event::Usage {
                            context: None,
                            turn: Some(crate::provider_usage::TurnUsage {
                                input_tokens,
                                cached_input_tokens,
                                output_tokens,
                                reasoning_output_tokens: None,
                                elapsed_ms,
                            }),
                        });
                    }
                }
                let exit_code = value["exit_code"].as_i64().unwrap_or(0);
                let err = error(&value["error"]);
                let final_text = text(&value, "text");
                let status = if exit_code != 0 || err.is_some() {
                    "failed"
                } else {
                    "completed"
                };
                events.push(end(
                    status,
                    (!final_text.is_empty()).then_some(final_text),
                    err,
                ));
                events
            }
            _ => vec![],
        }
    }
}

#[cfg(test)]
mod hermes_tests {
    use super::*;

    #[test]
    fn folds_hermes_stream_json_events_and_tokens() {
        let mut s = Stream::new(Provider::Hermes);
        let init = s.fold_line(
            r#"{"type":"system","subtype":"init","model":"gemini-4-neon","session_id":"20261213_143052_abc123"}"#,
        );
        assert_eq!(s.session_id.as_deref(), Some("20261213_143052_abc123"));
        assert!(matches!(init.first(), Some(Event::Activity { .. })));

        let delta = s.fold_line(r#"{"type":"text","text":"Hello from Hermes"}"#);
        assert!(matches!(
            delta.first(),
            Some(Event::AssistantDelta { text }) if text == "Hello from Hermes"
        ));

        let tool_use = s.fold_line(
            r#"{"type":"tool_use","name":"read_file","tool_call_id":"call_1","input":{"path":"Cargo.toml"}}"#,
        );
        assert!(
            matches!(tool_use.first(), Some(Event::ToolStart { name, .. }) if name == "read_file")
        );

        let tool_res = s.fold_line(
            r#"{"type":"tool_result","name":"read_file","tool_call_id":"call_1","output":"ok","is_error":false}"#,
        );
        assert!(tool_res
            .iter()
            .any(|e| matches!(e, Event::ToolEnd { status, .. } if status == "completed")));

        let done = s.fold_line(
            r#"{"type":"result","session_id":"20261213_143052_abc123","exit_code":0,"text":"Hello from Hermes","tokens":{"input":120,"output":45,"cache_read":60},"duration_ms":850}"#,
        );
        assert!(done
            .iter()
            .any(|e| matches!(e, Event::Usage { turn: Some(t), .. } if t.output_tokens == Some(45) && t.cached_input_tokens == Some(60))));
        assert!(done
            .iter()
            .any(|e| matches!(e, Event::TurnEnd { status, .. } if status == "completed")));
    }
}
