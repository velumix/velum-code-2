//! Incremental Server-Sent Events (SSE) parser and Muse multi-agent event
//! normalizer.

use std::path::PathBuf;

use agent_core::{
    AgentEvent, ProviderErrorCode, StopReason, ToolCallId, TurnId, UnifiedDiff,
};
use serde_json::Value;

/// One decoded Server-Sent Event frame (`event:` + `data:`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseFrame {
    pub event: String,
    pub data: String,
}

/// Incremental UTF-8 SSE frame decoder that tolerates chunk boundaries mid-line
/// and supports both `\n\n` and `\r\n\r\n` delimiters.
#[derive(Debug, Default)]
pub struct SseDecoder {
    buffer: String,
    current_event: Option<String>,
    current_data: Vec<String>,
}

impl SseDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends raw UTF-8 text from an HTTP chunk and returns any completed SSE frames.
    pub fn push(&mut self, chunk: &str) -> Vec<SseFrame> {
        self.buffer.push_str(chunk);
        let mut frames = Vec::new();
        while let Some(pos) = self.buffer.find('\n') {
            let line = self.buffer[..pos].trim_end_matches('\r').to_owned();
            self.buffer.drain(..=pos);
            self.process_line(&line, &mut frames);
        }
        frames
    }

    /// Flushes any trailing buffered frame on EOF.
    pub fn finish(&mut self) -> Vec<SseFrame> {
        let mut frames = Vec::new();
        if !self.buffer.is_empty() {
            let line = self.buffer.trim_end_matches('\r').to_owned();
            self.buffer.clear();
            self.process_line(&line, &mut frames);
        }
        self.flush_frame(&mut frames);
        frames
    }

    fn process_line(&mut self, line: &str, out: &mut Vec<SseFrame>) {
        if line.is_empty() {
            self.flush_frame(out);
            return;
        }
        if line.starts_with(':') {
            return; // SSE heartbeat / comment line
        }
        let (field, rest) = match line.split_once(':') {
            Some((f, r)) => (f, r.strip_prefix(' ').unwrap_or(r)),
            None => (line, ""),
        };
        match field {
            "event" => self.current_event = Some(rest.to_owned()),
            "data" => self.current_data.push(rest.to_owned()),
            _ => {}
        }
    }

    fn flush_frame(&mut self, out: &mut Vec<SseFrame>) {
        if self.current_data.is_empty() && self.current_event.is_none() {
            return;
        }
        let event = self
            .current_event
            .take()
            .unwrap_or_else(|| "message".to_owned());
        let data = self.current_data.join("\n");
        self.current_data.clear();
        if !data.is_empty() {
            out.push(SseFrame { event, data });
        }
    }
}

/// Translates one Muse SSE frame into canonical [`AgentEvent`]s, normalizing
/// multi-agent planner steps into `ReasoningDelta` and sub-agent tool events
/// into `ToolCallRequested` / `ToolCallCompleted`.
pub fn normalize_muse_sse(turn_id: &TurnId, frame: &SseFrame) -> Vec<AgentEvent> {
    if frame.data.trim() == "[DONE]" {
        return vec![AgentEvent::TurnCompleted {
            turn_id: turn_id.clone(),
            stop_reason: StopReason::EndTurn,
        }];
    }
    let Ok(value) = serde_json::from_str::<Value>(&frame.data) else {
        return Vec::new();
    };
    let kind = if !frame.event.is_empty() && frame.event != "message" {
        frame.event.as_str()
    } else {
        value["type"].as_str().unwrap_or_default()
    };

    match kind {
        "content_block_delta" => {
            let delta = &value["delta"];
            let delta_type = delta["type"].as_str().unwrap_or("text_delta");
            if delta_type == "thinking_delta" {
                let text = delta["thinking"]
                    .as_str()
                    .or_else(|| delta["text"].as_str())
                    .unwrap_or_default();
                if text.is_empty() {
                    Vec::new()
                } else {
                    vec![AgentEvent::ReasoningDelta {
                        turn_id: turn_id.clone(),
                        text: text.to_owned(),
                    }]
                }
            } else {
                let text = delta["text"]
                    .as_str()
                    .or_else(|| value["text"].as_str())
                    .unwrap_or_default();
                if text.is_empty() {
                    Vec::new()
                } else {
                    vec![AgentEvent::MessageDelta {
                        turn_id: turn_id.clone(),
                        text: text.to_owned(),
                    }]
                }
            }
        }
        "thinking_delta" | "planner_step" | "delegation_plan" => {
            let text = value["text"]
                .as_str()
                .or_else(|| value["thinking"].as_str())
                .or_else(|| value["summary"].as_str())
                .unwrap_or_default();
            if text.is_empty() {
                Vec::new()
            } else {
                vec![AgentEvent::ReasoningDelta {
                    turn_id: turn_id.clone(),
                    text: text.to_owned(),
                }]
            }
        }
        "tool_call_requested" | "approval_required" | "subagent_tool_start" => {
            let call_id = ToolCallId::from(
                value["call_id"]
                    .as_str()
                    .or_else(|| value["id"].as_str())
                    .unwrap_or("muse-tool"),
            );
            let tool_name = value["tool_name"]
                .as_str()
                .or_else(|| value["name"].as_str())
                .unwrap_or("tool")
                .to_owned();
            let requires_approval = value["requires_approval"]
                .as_bool()
                .unwrap_or(kind == "approval_required");
            let preview_diff = value.get("preview_diff").and_then(|d| {
                let path = d["path"].as_str()?;
                let patch = d["patch"].as_str()?;
                Some(UnifiedDiff {
                    path: PathBuf::from(path),
                    patch: patch.to_owned(),
                })
            });
            vec![AgentEvent::ToolCallRequested {
                turn_id: turn_id.clone(),
                call_id,
                tool_name,
                arguments: value["arguments"].clone(),
                requires_approval,
                preview_diff,
            }]
        }
        "tool_call_completed" | "tool_result" | "subagent_tool_end" => {
            let call_id = ToolCallId::from(
                value["call_id"]
                    .as_str()
                    .or_else(|| value["id"].as_str())
                    .unwrap_or("muse-tool"),
            );
            let success = value["success"].as_bool().unwrap_or(true);
            vec![AgentEvent::ToolCallCompleted {
                turn_id: turn_id.clone(),
                call_id,
                success,
                output: value["output"].clone(),
            }]
        }
        "artifact_updated" => {
            let path = value["path"].as_str().unwrap_or("artifact.md");
            let summary = value["summary"]
                .as_str()
                .unwrap_or("Artifact updated")
                .to_owned();
            vec![AgentEvent::ArtifactUpdated {
                turn_id: turn_id.clone(),
                path: PathBuf::from(path),
                summary,
            }]
        }
        "usage" | "usage_updated" => {
            let input = value["input_tokens"].as_u64().unwrap_or(0);
            let output = value["output_tokens"].as_u64().unwrap_or(0);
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
        "message_stop" | "turn_completed" => {
            let stop_reason = match value["stop_reason"].as_str().unwrap_or("end_turn") {
                "end_turn" => StopReason::EndTurn,
                "cancelled" => StopReason::Cancelled,
                "max_tokens" => StopReason::MaxTokens,
                "tool_error" => StopReason::ToolError,
                "provider_failure" => StopReason::ProviderFailure,
                _ => StopReason::EndTurn,
            };
            vec![AgentEvent::TurnCompleted {
                turn_id: turn_id.clone(),
                stop_reason,
            }]
        }
        "error" => {
            let message = value["message"]
                .as_str()
                .or_else(|| value["error"]["message"].as_str())
                .unwrap_or("Muse stream error")
                .to_owned();
            let recoverable = value["recoverable"].as_bool().unwrap_or(false);
            let code = match value["code"].as_str().unwrap_or_default() {
                "auth_failed" => ProviderErrorCode::AuthFailed,
                "rate_limited" => ProviderErrorCode::RateLimited,
                "timeout" => ProviderErrorCode::Timeout,
                "protocol_mismatch" => ProviderErrorCode::ProtocolMismatch,
                _ => ProviderErrorCode::TransportError,
            };
            vec![AgentEvent::Error {
                turn_id: Some(turn_id.clone()),
                code,
                message,
                recoverable,
            }]
        }
        _ => Vec::new(),
    }
}
