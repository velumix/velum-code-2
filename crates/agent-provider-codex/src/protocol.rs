//! Pure JSON-RPC / JSONL protocol translator for Codex CLI (`codex app-server`
//! v2 notifications/requests and `codex exec --json` frames).

use std::collections::HashMap;
use std::path::PathBuf;

use agent_core::{
    AgentEvent, ApprovalDecision, ProviderErrorCode, StopReason, ToolCallId, TurnId, UnifiedDiff,
};
use serde_json::{json, Value};

/// An inbound approval request from Codex that requires a JSON-RPC reply on stdin.
#[derive(Debug, Clone)]
pub struct PendingCodexApproval {
    pub rpc_id: Value,
    pub method: String,
    pub call_id: ToolCallId,
    pub tool_name: String,
    pub arguments: Value,
    pub preview_diff: Option<UnifiedDiff>,
}

/// Stateful normalizer for Codex CLI JSON-RPC / JSONL lines.
#[derive(Debug, Default)]
pub struct CodexProtocolParser {
    /// Cached item payloads by `itemId` so approval requests can attach proposed diffs.
    items: HashMap<String, Value>,
    /// Cumulative text buffers for `exec --json` `item.updated` diff extraction.
    accumulated_text: HashMap<String, String>,
}

impl CodexProtocolParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Formats the JSON-RPC response payload expected by Codex for an approval decision.
    pub fn approval_response_frame(
        rpc_id: &Value,
        method: &str,
        decision: ApprovalDecision,
    ) -> Value {
        let decision_str = match (method, decision) {
            // `fileChange` only supports once/decline in Codex app-server v2.
            (m, ApprovalDecision::ApproveForSession) if m.contains("fileChange") => "accept",
            (_, ApprovalDecision::ApproveOnce) => "accept",
            (_, ApprovalDecision::ApproveForSession) => "acceptForSession",
            (_, ApprovalDecision::Deny) => "decline",
        };
        json!({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "result": { "decision": decision_str }
        })
    }

    /// Parses a server-initiated JSON-RPC request (`id` + `method`) into a
    /// [`PendingCodexApproval`] when it represents a tool/patch approval gate.
    pub fn parse_approval_request(&self, value: &Value) -> Option<PendingCodexApproval> {
        let rpc_id = value.get("id")?.clone();
        let method = value["method"].as_str()?.to_owned();
        let params = &value["params"];

        let (tool_name, preview_diff) = match method.as_str() {
            "item/commandExecution/requestApproval" | "exec_command_approval" => {
                ("shell".to_owned(), None)
            }
            "item/fileChange/requestApproval" | "apply_patch_approval" => {
                let diff = extract_preview_diff(params, &self.items);
                ("apply_patch".to_owned(), diff)
            }
            "item/permissions/requestApproval" => ("permissions".to_owned(), None),
            _ => return None,
        };

        let call_id = params["itemId"]
            .as_str()
            .or_else(|| params["call_id"].as_str())
            .filter(|s| !s.is_empty())
            .map(ToolCallId::from)
            .unwrap_or_else(|| ToolCallId(format!("codex-rpc-{rpc_id}")));

        Some(PendingCodexApproval {
            rpc_id,
            method,
            call_id,
            tool_name,
            arguments: params.clone(),
            preview_diff,
        })
    }

    /// Normalizes one Codex notification (`method` without `id`) or `exec --json`
    /// record into zero or more canonical [`AgentEvent`]s.
    pub fn parse_notification(&mut self, turn_id: &TurnId, value: &Value) -> Vec<AgentEvent> {
        if let Some(method) = value["method"].as_str() {
            return self.parse_rpc_notification(turn_id, method, &value["params"]);
        }
        if let Some(kind) = value["type"].as_str() {
            return self.parse_exec_jsonl(turn_id, kind, value);
        }
        Vec::new()
    }

    fn parse_rpc_notification(
        &mut self,
        turn_id: &TurnId,
        method: &str,
        params: &Value,
    ) -> Vec<AgentEvent> {
        match method {
            "item/agentMessage/delta" => {
                let delta = params["delta"].as_str().unwrap_or_default();
                if delta.is_empty() {
                    Vec::new()
                } else {
                    vec![AgentEvent::MessageDelta {
                        turn_id: turn_id.clone(),
                        text: delta.to_owned(),
                    }]
                }
            }
            "item/reasoning/delta" | "item/reasoning/summaryTextDelta" => {
                let delta = params["delta"].as_str().unwrap_or_default();
                if delta.is_empty() {
                    Vec::new()
                } else {
                    vec![AgentEvent::ReasoningDelta {
                        turn_id: turn_id.clone(),
                        text: delta.to_owned(),
                    }]
                }
            }
            "item/started" => {
                let item = &params["item"];
                if let Some(id) = item["id"].as_str().filter(|s| !s.is_empty()) {
                    self.items.insert(id.to_owned(), item.clone());
                }
                let kind = item["type"].as_str().unwrap_or_default();
                match kind {
                    "commandExecution" | "fileChange" | "mcpToolCall" | "webSearch" => {
                        let call_id = ToolCallId::from(item["id"].as_str().unwrap_or("tool"));
                        let preview_diff = (kind == "fileChange")
                            .then(|| extract_diff_from_item(item))
                            .flatten();
                        vec![AgentEvent::ToolCallRequested {
                            turn_id: turn_id.clone(),
                            call_id,
                            tool_name: normalize_tool_name(kind, item),
                            arguments: item.clone(),
                            requires_approval: false,
                            preview_diff,
                        }]
                    }
                    _ => Vec::new(),
                }
            }
            "item/completed" => {
                let item = &params["item"];
                if let Some(id) = item["id"].as_str().filter(|s| !s.is_empty()) {
                    self.items.insert(id.to_owned(), item.clone());
                }
                let kind = item["type"].as_str().unwrap_or_default();
                match kind {
                    "commandExecution" | "fileChange" | "mcpToolCall" | "webSearch" => {
                        let call_id = ToolCallId::from(item["id"].as_str().unwrap_or("tool"));
                        let status = item["status"].as_str().unwrap_or("completed");
                        let exit_nonzero = item["exitCode"].as_i64().is_some_and(|c| c != 0);
                        let success =
                            !matches!(status, "failed" | "declined" | "error") && !exit_nonzero;
                        let mut events = vec![AgentEvent::ToolCallCompleted {
                            turn_id: turn_id.clone(),
                            call_id,
                            success,
                            output: item.clone(),
                        }];
                        if kind == "fileChange" && success {
                            if let Some(diff) = extract_diff_from_item(item) {
                                events.push(AgentEvent::ArtifactUpdated {
                                    turn_id: turn_id.clone(),
                                    path: diff.path,
                                    summary: "Applied file changes".into(),
                                });
                            }
                        }
                        events
                    }
                    _ => Vec::new(),
                }
            }
            "thread/tokenUsage/updated" => {
                let total = &params["tokenUsage"]["total"];
                let input = total["inputTokens"].as_u64().unwrap_or(0);
                let output = total["outputTokens"].as_u64().unwrap_or(0);
                if input > 0 || output > 0 {
                    vec![AgentEvent::UsageUpdated {
                        turn_id: turn_id.clone(),
                        input_tokens: input,
                        output_tokens: output,
                    }]
                } else {
                    Vec::new()
                }
            }
            "turn/completed" => {
                let stop_reason = match params["turn"]["status"].as_str() {
                    Some("completed") => StopReason::EndTurn,
                    Some("interrupted") | Some("cancelled") => StopReason::Cancelled,
                    Some("max_tokens") => StopReason::MaxTokens,
                    _ => StopReason::ProviderFailure,
                };
                vec![AgentEvent::TurnCompleted {
                    turn_id: turn_id.clone(),
                    stop_reason,
                }]
            }
            "error" => {
                let message = params["error"]["message"]
                    .as_str()
                    .or_else(|| params["message"].as_str())
                    .unwrap_or("Codex reported an error")
                    .to_owned();
                let recoverable = params["willRetry"].as_bool().unwrap_or(false);
                vec![AgentEvent::Error {
                    turn_id: Some(turn_id.clone()),
                    code: classify_error_code(&message),
                    message,
                    recoverable,
                }]
            }
            _ => Vec::new(),
        }
    }

    fn parse_exec_jsonl(&mut self, turn_id: &TurnId, kind: &str, value: &Value) -> Vec<AgentEvent> {
        match kind {
            "item.delta" => {
                let delta = value["delta"].as_str().unwrap_or_default();
                if delta.is_empty() {
                    Vec::new()
                } else {
                    vec![AgentEvent::MessageDelta {
                        turn_id: turn_id.clone(),
                        text: delta.to_owned(),
                    }]
                }
            }
            "item.started" | "item.updated" | "item.completed" => {
                let item = &value["item"];
                let id = item["id"].as_str().unwrap_or("item").to_owned();
                let item_type = item["type"].as_str().unwrap_or_default();
                if item_type == "agent_message" {
                    let full = item["text"].as_str().unwrap_or_default().to_owned();
                    let prev = self.accumulated_text.entry(id).or_default();
                    let addition = full
                        .strip_prefix(prev.as_str())
                        .unwrap_or(if prev.is_empty() { &full } else { "" })
                        .to_owned();
                    *prev = full;
                    if addition.is_empty() {
                        Vec::new()
                    } else {
                        vec![AgentEvent::MessageDelta {
                            turn_id: turn_id.clone(),
                            text: addition,
                        }]
                    }
                } else if item_type == "reasoning" {
                    let text = item["text"].as_str().unwrap_or_default();
                    if text.is_empty() {
                        Vec::new()
                    } else {
                        vec![AgentEvent::ReasoningDelta {
                            turn_id: turn_id.clone(),
                            text: text.to_owned(),
                        }]
                    }
                } else if kind == "item.completed"
                    && matches!(
                        item_type,
                        "command_execution" | "file_change" | "mcp_tool_call"
                    )
                {
                    let status = item["status"].as_str().unwrap_or("completed");
                    let success = status != "failed"
                        && status != "declined"
                        && !item["exit_code"].as_i64().is_some_and(|c| c != 0);
                    vec![AgentEvent::ToolCallCompleted {
                        turn_id: turn_id.clone(),
                        call_id: ToolCallId(id),
                        success,
                        output: item.clone(),
                    }]
                } else {
                    Vec::new()
                }
            }
            "turn.completed" => {
                let mut events = Vec::new();
                let usage = &value["usage"];
                let input = usage["input_tokens"].as_u64().unwrap_or(0);
                let output = usage["output_tokens"].as_u64().unwrap_or(0);
                if input > 0 || output > 0 {
                    events.push(AgentEvent::UsageUpdated {
                        turn_id: turn_id.clone(),
                        input_tokens: input,
                        output_tokens: output,
                    });
                }
                events.push(AgentEvent::TurnCompleted {
                    turn_id: turn_id.clone(),
                    stop_reason: StopReason::EndTurn,
                });
                events
            }
            "turn.failed" => {
                let message = value["error"]["message"]
                    .as_str()
                    .unwrap_or("Codex turn failed")
                    .to_owned();
                vec![
                    AgentEvent::Error {
                        turn_id: Some(turn_id.clone()),
                        code: classify_error_code(&message),
                        message,
                        recoverable: false,
                    },
                    AgentEvent::TurnCompleted {
                        turn_id: turn_id.clone(),
                        stop_reason: StopReason::ProviderFailure,
                    },
                ]
            }
            _ => Vec::new(),
        }
    }
}

fn normalize_tool_name(kind: &str, item: &Value) -> String {
    match kind {
        "commandExecution" => "shell".into(),
        "fileChange" => "apply_patch".into(),
        "webSearch" => "web_search".into(),
        "mcpToolCall" => item["tool"].as_str().unwrap_or("mcp_tool").to_owned(),
        other => other.to_owned(),
    }
}

fn extract_preview_diff(params: &Value, items: &HashMap<String, Value>) -> Option<UnifiedDiff> {
    if let Some(diff) = extract_diff_from_item(params) {
        return Some(diff);
    }
    let item_id = params["itemId"].as_str()?;
    let item = items.get(item_id)?;
    extract_diff_from_item(item)
}

fn extract_diff_from_item(item: &Value) -> Option<UnifiedDiff> {
    if let Some(patch) = item["patch"].as_str().filter(|s| !s.is_empty()) {
        let path = item["path"].as_str().unwrap_or("workspace.patch");
        return Some(UnifiedDiff {
            path: PathBuf::from(path),
            patch: patch.to_owned(),
        });
    }
    let changes = item["changes"].as_array()?;
    let first = changes.first()?;
    let path = first["path"].as_str().unwrap_or("workspace.patch");
    let patch = first["diff"]
        .as_str()
        .or_else(|| first["patch"].as_str())
        .unwrap_or_default();
    Some(UnifiedDiff {
        path: PathBuf::from(path),
        patch: patch.to_owned(),
    })
}

fn classify_error_code(message: &str) -> ProviderErrorCode {
    let lower = message.to_ascii_lowercase();
    if lower.contains("401") || lower.contains("auth") || lower.contains("login") {
        ProviderErrorCode::AuthFailed
    } else if lower.contains("429") || lower.contains("rate limit") {
        ProviderErrorCode::RateLimited
    } else if lower.contains("timeout") || lower.contains("timed out") {
        ProviderErrorCode::Timeout
    } else {
        ProviderErrorCode::TransportError
    }
}
