//! Outbound Discord formatting: secret scrubbing, code-fence-preserving 2,000-char
//! chunking, approval button `custom_id` encoding, and rich embed builders.

use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;

use agent_core::{ApprovalDecision, SessionId, StopReason, ToolCallId, UnifiedDiff};
use regex::Regex;
use serde_json::{json, Value};

/// Discord's hard message content length limit.
pub const DISCORD_MAX_MESSAGE_CHARS: usize = 2_000;
/// Maximum inline diff length before attaching as a `.diff` file upload.
pub const MAX_INLINE_DIFF_CHARS: usize = 1_400;

static SECRET_PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    vec![
        // OpenAI / Anthropic / Stripe-like sk-* keys
        Regex::new(r"(?i)\bsk-(?:proj-|ant-|live-|test-)?[A-Za-z0-9_\-]{16,}\b").unwrap(),
        // GitHub tokens (ghp_, gho_, ghu_, ghs_, github_pat_)
        Regex::new(r"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}\b").unwrap(),
        Regex::new(r"\bgithub_pat_[A-Za-z0-9_]{20,}\b").unwrap(),
        // AWS access key IDs
        Regex::new(r"\bAKIA[0-9A-Z]{16}\b").unwrap(),
        // Discord Bot tokens (3 dot-separated base64-ish segments)
        Regex::new(r"\b[MN][A-Za-z\d]{23,28}\.[A-Za-z\d_-]{6}\.[A-Za-z\d_-]{27,}\b").unwrap(),
        // Discord webhook URLs
        Regex::new(r"https?://(?:discord\.com|discordapp\.com)/api/webhooks/\d+/[A-Za-z0-9_\-]+")
            .unwrap(),
        // Bearer / Authorization tokens
        Regex::new(r"(?i)\bBearer\s+[A-Za-z0-9\-._~+/]+=*\b").unwrap(),
        // Generic KEY=value / TOKEN=value / SECRET=value / PASSWORD=value env assignments
        Regex::new(
            r#"(?i)\b([A-Z0-9_]*(?:API_KEY|SECRET|TOKEN|PASSWORD|PASSWD|PRIVATE_KEY)[A-Z0-9_]*)\s*[:=]\s*["']?([^\s"']{8,})["']?"#,
        )
        .unwrap(),
        // PEM private key blocks
        Regex::new(r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?-----END [A-Z ]*PRIVATE KEY-----")
            .unwrap(),
    ]
});

/// Scrubs credentials, API keys, webhook URLs, private keys, and high-entropy
/// env assignments before posting diffs or tool arguments to Discord.
pub fn redact_secrets(input: &str) -> String {
    let mut out = input.to_owned();
    for (ix, re) in SECRET_PATTERNS.iter().enumerate() {
        if ix == 7 {
            // Preserve the env var name while redacting the secret value.
            out = re.replace_all(&out, "$1=[REDACTED]").into_owned();
        } else {
            out = re.replace_all(&out, "[REDACTED]").into_owned();
        }
    }
    out
}

/// Splits `text` into chunks each `<= max_chars` (characters, not just bytes),
/// preferring paragraph/line boundaries and automatically closing & reopening
/// triple-backtick code fences across chunk boundaries.
pub fn chunk_discord_message(text: &str, max_chars: usize) -> Vec<String> {
    let limit = max_chars.max(64);
    if text.chars().count() <= limit {
        return vec![text.to_owned()];
    }

    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut active_fence_lang: Option<String> = None;

    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        let fence_toggle = if let Some(rest) = trimmed.strip_prefix("```") {
            Some(rest.trim().to_owned())
        } else {
            None
        };

        let close_overhead = if active_fence_lang.is_some() { 5 } else { 0 }; // "\n```"
        let line_chars = line.chars().count();
        let cur_chars = current.chars().count();

        if cur_chars > 0 && cur_chars + line_chars + close_overhead > limit {
            flush_chunk(&mut chunks, &mut current, active_fence_lang.as_deref());
        }

        // Handle single lines longer than the limit by hard-splitting on char boundaries.
        let mut remaining = line;
        while !remaining.is_empty() {
            let overhead = if active_fence_lang.is_some() { 5 } else { 0 };
            let avail = limit.saturating_sub(current.chars().count() + overhead);
            if remaining.chars().count() <= avail {
                current.push_str(remaining);
                break;
            }
            if avail == 0 {
                flush_chunk(&mut chunks, &mut current, active_fence_lang.as_deref());
                continue;
            }
            let split_byte = remaining
                .char_indices()
                .nth(avail)
                .map_or(remaining.len(), |(b, _)| b);
            current.push_str(&remaining[..split_byte]);
            remaining = &remaining[split_byte..];
            if !remaining.is_empty() {
                flush_chunk(&mut chunks, &mut current, active_fence_lang.as_deref());
            }
        }

        if let Some(lang) = fence_toggle {
            if active_fence_lang.is_some() {
                active_fence_lang = None;
            } else {
                active_fence_lang = Some(lang);
            }
        }
    }

    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

fn flush_chunk(chunks: &mut Vec<String>, current: &mut String, active_fence_lang: Option<&str>) {
    if let Some(lang) = active_fence_lang {
        if !current.ends_with('\n') {
            current.push('\n');
        }
        current.push_str("```");
        chunks.push(std::mem::take(current));
        current.push_str("```");
        current.push_str(lang);
        current.push('\n');
    } else {
        chunks.push(std::mem::take(current));
    }
}

/// Encodes an interactive Discord button `custom_id` (always `<= 100` chars).
pub fn encode_approval_custom_id(
    session_id: &SessionId,
    call_id: &ToolCallId,
    decision: ApprovalDecision,
) -> String {
    match decision {
        ApprovalDecision::ApproveOnce => format!("approve:{session_id}:{call_id}:once"),
        ApprovalDecision::ApproveForSession => format!("approve:{session_id}:{call_id}:session"),
        ApprovalDecision::Deny => format!("deny:{session_id}:{call_id}"),
    }
}

/// Decodes a Discord button `custom_id` back into `(SessionId, ToolCallId, ApprovalDecision)`.
pub fn decode_approval_custom_id(
    custom_id: &str,
) -> Option<(SessionId, ToolCallId, ApprovalDecision)> {
    let parts: Vec<&str> = custom_id.split(':').collect();
    match parts.as_slice() {
        ["approve", sid, cid, "once"] if !sid.is_empty() && !cid.is_empty() => Some((
            SessionId::from(*sid),
            ToolCallId::from(*cid),
            ApprovalDecision::ApproveOnce,
        )),
        ["approve", sid, cid, "session"] if !sid.is_empty() && !cid.is_empty() => Some((
            SessionId::from(*sid),
            ToolCallId::from(*cid),
            ApprovalDecision::ApproveForSession,
        )),
        ["deny", sid, cid] if !sid.is_empty() && !cid.is_empty() => Some((
            SessionId::from(*sid),
            ToolCallId::from(*cid),
            ApprovalDecision::Deny,
        )),
        _ => None,
    }
}

/// Formats a reasoning trace snippet as a subtle Discord quote block.
pub fn format_reasoning_header(reasoning: &str) -> String {
    let scrubbed = redact_secrets(reasoning);
    let trimmed = scrubbed.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let clipped: String = trimmed.chars().take(280).collect();
    let ellipsis = if trimmed.chars().count() > 280 {
        "…"
    } else {
        ""
    };
    format!("> *Thinking: {clipped}{ellipsis}*\n\n")
}

/// Builds a Discord approval card payload (embed + interactive Action Row buttons).
pub fn build_approval_message_payload(
    session_id: &SessionId,
    call_id: &ToolCallId,
    tool_name: &str,
    arguments: &Value,
    preview_diff: Option<&UnifiedDiff>,
    resolved_banner: Option<&str>,
) -> Value {
    let args_pretty = serde_json::to_string_pretty(arguments).unwrap_or_default();
    let args_clean = redact_secrets(&args_pretty);
    let args_clipped: String = args_clean.chars().take(900).collect();

    let mut desc = format!("**Tool:** `{tool_name}`\n```json\n{args_clipped}\n```");
    if let Some(diff) = preview_diff {
        let diff_clean = redact_secrets(&diff.patch);
        let diff_clipped: String = diff_clean.chars().take(MAX_INLINE_DIFF_CHARS).collect();
        desc.push_str(&format!(
            "\n**Diff (`{}`):**\n```diff\n{diff_clipped}\n```",
            diff.path.display()
        ));
    }
    if let Some(banner) = resolved_banner {
        desc.push_str(&format!("\n\n**Status:** {banner}"));
    }

    let disabled = resolved_banner.is_some();
    let color = if disabled { 0x3BA56C } else { 0xE3A83B };
    let title = if disabled {
        format!("Tool Approval Resolved · {tool_name}")
    } else {
        format!("Tool Approval Required · {tool_name}")
    };

    json!({
        "embeds": [{
            "title": title,
            "description": desc,
            "color": color
        }],
        "components": [{
            "type": 1,
            "components": [
                {
                    "type": 2,
                    "style": 3,
                    "label": "Approve Once",
                    "custom_id": encode_approval_custom_id(session_id, call_id, ApprovalDecision::ApproveOnce),
                    "disabled": disabled
                },
                {
                    "type": 2,
                    "style": 1,
                    "label": "Approve for Session",
                    "custom_id": encode_approval_custom_id(session_id, call_id, ApprovalDecision::ApproveForSession),
                    "disabled": disabled
                },
                {
                    "type": 2,
                    "style": 4,
                    "label": "Deny",
                    "custom_id": encode_approval_custom_id(session_id, call_id, ApprovalDecision::Deny),
                    "disabled": disabled
                }
            ]
        }]
    })
}

/// Builds a rich embed for `AgentEvent::ArtifactUpdated`.
pub fn build_artifact_embed(path: &Path, summary: &str) -> Value {
    json!({
        "title": format!("Artifact Updated · {}", path.display()),
        "description": redact_secrets(summary),
        "color": 0x3B9AE1
    })
}

/// Builds a compact turn-summary footer embed for `UsageUpdated` / `TurnCompleted`.
pub fn build_turn_footer_embed(
    stop_reason: StopReason,
    input_tokens: u64,
    output_tokens: u64,
    elapsed: Duration,
) -> Value {
    let color = match stop_reason {
        StopReason::EndTurn => 0x3BA56C,
        StopReason::Cancelled => 0xE3A83B,
        StopReason::MaxTokens | StopReason::ToolError | StopReason::ProviderFailure => 0xD84C5C,
    };
    json!({
        "color": color,
        "footer": {
            "text": format!(
                "{stop_reason:?} · in {input_tokens} / out {output_tokens} tok · {:.1}s",
                elapsed.as_secs_f64()
            )
        }
    })
}
