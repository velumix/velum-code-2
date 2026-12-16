//! Discord Gateway v10 ingress payload parser for `MESSAGE_CREATE` and
//! `INTERACTION_CREATE` (button approvals + `/session` slash commands).

use agent_core::{ApprovalDecision, ProviderKind, SessionId, ToolCallId};
use serde_json::{json, Value};

use crate::api::DiscordId;
use crate::format::decode_approval_custom_id;

/// One attachment metadata item received on a Discord `MESSAGE_CREATE` event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboundAttachment {
    pub filename: String,
    pub content_type: String,
    pub url: String,
}

/// Supported `/session` slash subcommands from Discord.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionSlashCommand {
    New { provider: ProviderKind },
    Switch { provider: ProviderKind },
    Cancel,
    Status,
}

/// Normalized inbound Discord Gateway event ready for [`crate::DiscordBridgeService`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GatewayEvent {
    MessageCreate {
        thread_id: DiscordId,
        author_id: u64,
        author_name: String,
        is_bot: bool,
        content: String,
        attachments: Vec<InboundAttachment>,
    },
    ApprovalButton {
        interaction_id: String,
        interaction_token: String,
        thread_id: DiscordId,
        message_id: DiscordId,
        user_id: u64,
        user_name: String,
        session_id: SessionId,
        call_id: ToolCallId,
        decision: ApprovalDecision,
    },
    SlashCommand {
        interaction_id: String,
        interaction_token: String,
        channel_id: DiscordId,
        user_id: u64,
        command: SessionSlashCommand,
    },
}

/// Builds the Gateway v10 `IDENTIFY` payload (`op: 2`) requesting guild message
/// and message-content intents.
pub fn build_identify_payload(bot_token: &str) -> Value {
    // GUILDS (1<<0) | GUILD_MESSAGES (1<<9) | MESSAGE_CONTENT (1<<15)
    let intents: u64 = (1 << 0) | (1 << 9) | (1 << 15);
    json!({
        "op": 2,
        "d": {
            "token": bot_token,
            "intents": intents,
            "properties": {
                "os": std::env::consts::OS,
                "browser": "velum-agent-bridge",
                "device": "velum-agent-bridge"
            }
        }
    })
}

/// Parses a raw Discord Gateway v10 dispatch JSON frame (`op: 0`, `t`, `d`).
pub fn parse_gateway_dispatch(frame: &Value) -> Option<GatewayEvent> {
    if frame["op"].as_u64() != Some(0) {
        return None;
    }
    let event_name = frame["t"].as_str()?;
    let d = &frame["d"];

    match event_name {
        "MESSAGE_CREATE" => {
            let thread_id = DiscordId::from(d["channel_id"].as_str()?);
            let author = &d["author"];
            let author_id = author["id"].as_str()?.parse::<u64>().ok()?;
            let author_name = author["username"].as_str().unwrap_or("user").to_owned();
            let is_bot = author["bot"].as_bool().unwrap_or(false);
            let content = d["content"].as_str().unwrap_or_default().to_owned();
            let attachments = d["attachments"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|att| {
                    Some(InboundAttachment {
                        filename: att["filename"].as_str().unwrap_or("file").to_owned(),
                        content_type: att["content_type"]
                            .as_str()
                            .unwrap_or("application/octet-stream")
                            .to_owned(),
                        url: att["url"].as_str()?.to_owned(),
                    })
                })
                .collect();
            Some(GatewayEvent::MessageCreate {
                thread_id,
                author_id,
                author_name,
                is_bot,
                content,
                attachments,
            })
        }
        "INTERACTION_CREATE" => {
            let interaction_id = d["id"].as_str()?.to_owned();
            let interaction_token = d["token"].as_str()?.to_owned();
            let channel_id = DiscordId::from(d["channel_id"].as_str()?);
            let user_obj = if d["member"]["user"].is_object() {
                &d["member"]["user"]
            } else {
                &d["user"]
            };
            let user_id = user_obj["id"].as_str()?.parse::<u64>().ok()?;
            let user_name = user_obj["username"].as_str().unwrap_or("user").to_owned();

            match d["type"].as_u64() {
                // MESSAGE_COMPONENT (Button click)
                Some(3) => {
                    let custom_id = d["data"]["custom_id"].as_str()?;
                    let (session_id, call_id, decision) = decode_approval_custom_id(custom_id)?;
                    let message_id = DiscordId::from(d["message"]["id"].as_str()?);
                    Some(GatewayEvent::ApprovalButton {
                        interaction_id,
                        interaction_token,
                        thread_id: channel_id,
                        message_id,
                        user_id,
                        user_name,
                        session_id,
                        call_id,
                        decision,
                    })
                }
                // APPLICATION_COMMAND (/session ...)
                Some(2) => {
                    if d["data"]["name"].as_str() != Some("session") {
                        return None;
                    }
                    let sub = d["data"]["options"].as_array()?.first()?;
                    let sub_name = sub["name"].as_str()?;
                    let provider_opt = sub["options"]
                        .as_array()
                        .and_then(|opts| {
                            opts.iter()
                                .find(|o| o["name"].as_str() == Some("provider"))
                                .and_then(|o| o["value"].as_str())
                        })
                        .and_then(parse_provider_kind);
                    let command = match sub_name {
                        "new" => SessionSlashCommand::New {
                            provider: provider_opt.unwrap_or(ProviderKind::CodexCli),
                        },
                        "switch" => SessionSlashCommand::Switch {
                            provider: provider_opt?,
                        },
                        "cancel" => SessionSlashCommand::Cancel,
                        "status" => SessionSlashCommand::Status,
                        _ => return None,
                    };
                    Some(GatewayEvent::SlashCommand {
                        interaction_id,
                        interaction_token,
                        channel_id,
                        user_id,
                        command,
                    })
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn parse_provider_kind(raw: &str) -> Option<ProviderKind> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "muse" => Some(ProviderKind::Muse),
        "antigravity" | "agy" => Some(ProviderKind::Antigravity),
        "codex" | "codex_cli" | "codex-cli" | "openai" => Some(ProviderKind::CodexCli),
        _ => None,
    }
}
