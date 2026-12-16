//! Agent Client Protocol (ACP) & Antigravity event normalization.
//!
//! Translates ACP `session/update` notifications, `session/request_permission`
//! callbacks, and Antigravity artifact/diff payloads into canonical
//! `agent_core::AgentEvent` items.

use std::path::PathBuf;

use agent_core::{
    AgentEvent, ApprovalDecision, ProviderErrorCode, StopReason, ToolCallId, TurnId, UnifiedDiff,
};
use serde_json::{json, Value};

/// An ACP `session/request_permission` request awaiting a user decision.
#[derive(Debug, Clone)]
pub struct PendingAcpPermission {
    pub rpc_id: Value,
    pub call_id: ToolCallId,
    pub tool_name: String,
    pub arguments: Value,
    pub preview_diff: Option<UnifiedDiff>,
    pub allow_once_option_id: String,
    pub allow_always_option_id: String,
    pub reject_option_id: String,
}

/// Pure normalizer for ACP JSON-RPC payloads.
#[derive(Debug, Default)]
pub struct AcpProtocolParser;

impl AcpProtocolParser {
    pub fn new() -> Self {
        Self
    }

    /// Formats the JSON-RPC reply for an ACP `session/request_permission` call.
    pub fn permission_response_frame(
        pending: &PendingAcpPermission,
        decision: ApprovalDecision,
    ) -> Value {
        let option_id = match decision {
            ApprovalDecision::ApproveOnce => &pending.allow_once_option_id,
            ApprovalDecision::ApproveForSession => &pending.allow_always_option_id,
            ApprovalDecision::Deny => &pending.reject_option_id,
        };
        let outcome = if decision == ApprovalDecision::Deny {
            json!({ "outcome": "selected", "optionId": option_id })
        } else {
            json!({ "outcome": "selected", "optionId": option_id })
        };
        json!({
            "jsonrpc": "2.0",
            "id": pending.rpc_id,
            "result": { "outcome": outcome }
        })
    }

    /// Extracts a [`PendingAcpPermission`] from a server-initiated JSON-RPC request.
    pub fn parse_permission_request(&self, value: &Value) -> Option<PendingAcpPermission> {
        let rpc_id = value.get("id")?.clone();
        let method = value["method"].as_str()?;
        if !matches!(
            method,
            "session/request_permission" | "permission/request"
        ) {
            return None;
        }
        let params = &value["params"];
        let tool_call = &params["toolCall"];
        let call_id = tool_call["toolCallId"]
            .as_str()
            .or_else(|| params["toolCallId"].as_str())
            .filter(|s| !s.is_empty())
            .map(ToolCallId::from)
            .unwrap_or_else(|| ToolCallId(format!("acp-perm-{rpc_id}")));
        let tool_name = tool_call["title"]
            .as_str()
            .or_else(|| tool_call["kind"].as_str())
            .or_else(|| params["toolName"].as_str())
            .unwrap_or("tool")
            .to_owned();
        let preview_diff = extract_acp_diff(tool_call).or_else(|| extract_acp_diff(params));

        let mut allow_once = "allow_once".to_owned();
        let mut allow_always = "allow_always".to_owned();
        let mut reject = "reject_once".to_owned();
        if let Some(options) = params["options"].as_array() {
            for opt in options {
                let id = opt["optionId"].as_str().unwrap_or_default();
                let kind = opt["kind"].as_str().unwrap_or_default();
                if id.is_empty() {
                    continue;
                }
                match kind {
                    "allow_once" => allow_once = id.to_owned(),
                    "allow_always" => allow_always = id.to_owned(),
                    "reject_once" | "reject_always" => reject = id.to_owned(),
                    _ => {}
                }
            }
        }

        Some(PendingAcpPermission {
            rpc_id,
            call_id,
            tool_name,
            arguments: if tool_call["rawInput"].is_null() {
                params.clone()
            } else {
                tool_call["rawInput"].clone()
            },
            preview_diff,
            allow_once_option_id: allow_once,
            allow_always_option_id: allow_always,
            reject_option_id: reject,
        })
    }

    /// Translates an ACP `session/update` notification into canonical [`AgentEvent`]s.
    pub fn parse_notification(&self, turn_id: &TurnId, value: &Value) -> Vec<AgentEvent> {
        let method = value["method"].as_str().unwrap_or_default();
        if method != "session/update" {
            return Vec::new();
        }
        let update = &value["params"]["update"];
        let kind = update["sessionUpdate"]
            .as_str()
            .or_else(|| update["type"].as_str())
            .unwrap_or_default();

        match kind {
            "agent_thought_chunk" => {
                let text = extract_text_chunk(&update["content"]);
                if text.is_empty() {
                    Vec::new()
                } else {
                    vec![AgentEvent::ReasoningDelta {
                        turn_id: turn_id.clone(),
                        text,
                    }]
                }
            }
            "agent_message_chunk" => {
                let text = extract_text_chunk(&update["content"]);
                if text.is_empty() {
                    Vec::new()
                } else {
                    vec![AgentEvent::MessageDelta {
                        turn_id: turn_id.clone(),
                        text,
                    }]
                }
            }
            "tool_call" => {
                let call_id = ToolCallId::from(update["toolCallId"].as_str().unwrap_or("tool"));
                let tool_name = update["title"]
                    .as_str()
                    .or_else(|| update["kind"].as_str())
                    .unwrap_or("tool")
                    .to_owned();
                let preview_diff = extract_acp_diff(update);
                vec![AgentEvent::ToolCallRequested {
                    turn_id: turn_id.clone(),
                    call_id,
                    tool_name,
                    arguments: update["rawInput"].clone(),
                    requires_approval: false,
                    preview_diff,
                }]
            }
            "tool_call_update" => {
                let status = update["status"].as_str().unwrap_or_default();
                if !matches!(status, "completed" | "failed" | "denied" | "cancelled") {
                    return Vec::new();
                }
                let call_id = ToolCallId::from(update["toolCallId"].as_str().unwrap_or("tool"));
                let success = status == "completed";
                let mut events = vec![AgentEvent::ToolCallCompleted {
                    turn_id: turn_id.clone(),
                    call_id,
                    success,
                    output: if update["rawOutput"].is_null() {
                        update["content"].clone()
                    } else {
                        update["rawOutput"].clone()
                    },
                }];
                if success {
                    if let Some(diff) = extract_acp_diff(update) {
                        events.push(AgentEvent::ArtifactUpdated {
                            turn_id: turn_id.clone(),
                            path: diff.path,
                            summary: update["title"]
                                .as_str()
                                .unwrap_or("Updated workspace file")
                                .to_owned(),
                        });
                    }
                }
                events
            }
            "artifact_updated" | "task_boundary" => {
                let path = update["path"]
                    .as_str()
                    .unwrap_or("artifact.md");
                let summary = update["summary"]
                    .as_str()
                    .or_else(|| update["taskStatus"].as_str())
                    .unwrap_or("Artifact updated")
                    .to_owned();
                vec![AgentEvent::ArtifactUpdated {
                    turn_id: turn_id.clone(),
                    path: PathBuf::from(path),
                    summary,
                }]
            }
            "usage_update" => {
                let input = update["inputTokens"].as_u64().unwrap_or(0);
                let output = update["outputTokens"].as_u64().unwrap_or(0);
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
            "error" => {
                let message = update["message"]
                    .as_str()
                    .unwrap_or("Antigravity session error")
                    .to_owned();
                let recoverable = update["recoverable"].as_bool().unwrap_or(false);
                vec![AgentEvent::Error {
                    turn_id: Some(turn_id.clone()),
                    code: ProviderErrorCode::TransportError,
                    message,
                    recoverable,
                }]
            }
            _ => Vec::new(),
        }
    }

    /// Translates the final `session/prompt` JSON-RPC result into `StopReason`.
    pub fn parse_stop_reason(result: &Value) -> StopReason {
        match result["stopReason"].as_str().unwrap_or("end_turn") {
            "end_turn" | "stop_sequence" => StopReason::EndTurn,
            "cancelled" => StopReason::Cancelled,
            "max_tokens" | "max_turn_requests" => StopReason::MaxTokens,
            "tool_error" => StopReason::ToolError,
            _ => StopReason::EndTurn,
        }
    }
}

fn extract_text_chunk(content: &Value) -> String {
    if let Some(s) = content.as_str() {
        return s.to_owned();
    }
    if let Some(s) = content["text"].as_str() {
        return s.to_owned();
    }
    String::new()
}

fn extract_acp_diff(value: &Value) -> Option<UnifiedDiff> {
    if let Some(items) = value["content"].as_array() {
        for item in items {
            if item["type"].as_str() == Some("diff") {
                let path = item["path"].as_str().unwrap_or("workspace.diff");
                let patch = item["patch"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        let old = item["oldText"].as_str().unwrap_or_default();
                        let new = item["newText"].as_str().unwrap_or_default();
                        format!("--- a/{path}\n+++ b/{path}\n-{old}\n+{new}\n")
                    });
                return Some(UnifiedDiff {
                    path: PathBuf::from(path),
                    patch,
                });
            }
        }
    }
    if let Some(patch) = value["diff"].as_str().filter(|s| !s.is_empty()) {
        let path = value["path"].as_str().unwrap_or("workspace.diff");
        return Some(UnifiedDiff {
            path: PathBuf::from(path),
            patch: patch.to_owned(),
        });
    }
    None
}
