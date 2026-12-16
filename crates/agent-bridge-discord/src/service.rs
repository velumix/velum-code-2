//! [`DiscordBridgeService`] — Bidirectional session-to-thread router, 1.2 s
//! debounced progressive message editor, interactive approval handler, GPUI
//! race resolver, and allowlist security enforcer.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use agent_core::{
    AgentEvent, Attachment, MultiplexedItem, ProviderRegistry, SessionConfig, SessionId,
    SessionMultiplexer, ToolCallId, TurnId, UnifiedDiff, UserPrompt,
};
use serde_json::Value;

use crate::api::{DiscordApi, DiscordFileUpload, DiscordId};
use crate::format::{
    build_approval_message_payload, build_artifact_embed, build_turn_footer_embed,
    chunk_discord_message, format_reasoning_header, redact_secrets, DISCORD_MAX_MESSAGE_CHARS,
    MAX_INLINE_DIFF_CHARS,
};
use crate::gateway::{GatewayEvent, SessionSlashCommand};

/// Default Discord outbound edit debounce interval (1,200 ms to stay under 5 req / 5s).
pub const DEFAULT_DEBOUNCE_INTERVAL: Duration = Duration::from_millis(1_200);

/// Configuration for [`DiscordBridgeService`].
///
/// `Debug` redacts credentials so tokens never leak into tracing spans or logs.
#[derive(Clone)]
pub struct DiscordBridgeConfig {
    pub parent_channel_id: DiscordId,
    pub default_workspace: PathBuf,
    /// Mandatory Discord user snowflake allowlist; all other users are silently ignored.
    pub allowed_user_ids: HashSet<u64>,
    pub debounce_interval: Duration,
    /// Optional secret values kept only for convenience constructors (redacted in `Debug`).
    pub bot_token: Option<String>,
    pub webhook_url: Option<String>,
}

impl fmt::Debug for DiscordBridgeConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DiscordBridgeConfig")
            .field("parent_channel_id", &self.parent_channel_id)
            .field("default_workspace", &self.default_workspace)
            .field("allowed_user_count", &self.allowed_user_ids.len())
            .field("debounce_interval", &self.debounce_interval)
            .field("bot_token", &self.bot_token.as_ref().map(|_| "[REDACTED]"))
            .field(
                "webhook_url",
                &self.webhook_url.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

impl DiscordBridgeConfig {
    pub fn new(
        parent_channel_id: impl Into<DiscordId>,
        default_workspace: impl Into<PathBuf>,
        allowed_user_ids: impl IntoIterator<Item = u64>,
    ) -> Self {
        Self {
            parent_channel_id: parent_channel_id.into(),
            default_workspace: default_workspace.into(),
            allowed_user_ids: allowed_user_ids.into_iter().collect(),
            debounce_interval: DEFAULT_DEBOUNCE_INTERVAL,
            bot_token: None,
            webhook_url: None,
        }
    }

    pub fn with_debounce(mut self, interval: Duration) -> Self {
        self.debounce_interval = interval;
        self
    }

    pub fn is_authorized(&self, user_id: u64) -> bool {
        self.allowed_user_ids.contains(&user_id)
    }
}

#[derive(Clone)]
struct ApprovalCardRecord {
    thread_id: DiscordId,
    message_id: DiscordId,
    session_id: SessionId,
    call_id: ToolCallId,
    tool_name: String,
    arguments: Value,
    preview_diff: Option<UnifiedDiff>,
    resolved: bool,
}

struct BridgedSession {
    thread_id: DiscordId,
    workspace_name: String,
    mux: Arc<SessionMultiplexer>,
    active_turn: Mutex<Option<TurnId>>,
}

struct DiscordTurnAccumulator {
    thread_id: DiscordId,
    reasoning: String,
    body: String,
    /// Message IDs posted so far for the chunked segments of the current turn.
    posted_message_ids: Vec<DiscordId>,
    last_sent_chunks: Vec<String>,
    input_tokens: u64,
    output_tokens: u64,
    started_at: Instant,
    dirty: bool,
}

impl DiscordTurnAccumulator {
    fn new(thread_id: DiscordId) -> Self {
        Self {
            thread_id,
            reasoning: String::new(),
            body: String::new(),
            posted_message_ids: Vec::new(),
            last_sent_chunks: Vec::new(),
            input_tokens: 0,
            output_tokens: 0,
            started_at: Instant::now(),
            dirty: false,
        }
    }

    fn reset(&mut self) {
        self.reasoning.clear();
        self.body.clear();
        self.posted_message_ids.clear();
        self.last_sent_chunks.clear();
        self.input_tokens = 0;
        self.output_tokens = 0;
        self.started_at = Instant::now();
        self.dirty = false;
    }

    fn render_full_text(&self) -> String {
        let mut out = format_reasoning_header(&self.reasoning);
        out.push_str(&redact_secrets(&self.body));
        out
    }

    async fn flush(&mut self, api: &dyn DiscordApi, footer_embed: Option<Value>) {
        if !self.dirty && footer_embed.is_none() {
            return;
        }
        let full = self.render_full_text();
        let chunks = if full.trim().is_empty() {
            if footer_embed.is_some() {
                vec![String::new()]
            } else {
                self.dirty = false;
                return;
            }
        } else {
            chunk_discord_message(&full, DISCORD_MAX_MESSAGE_CHARS)
        };

        let last_ix = chunks.len().saturating_sub(1);
        for (ix, chunk) in chunks.iter().enumerate() {
            let embeds: Vec<Value> = if ix == last_ix {
                footer_embed.clone().into_iter().collect()
            } else {
                Vec::new()
            };
            if let Some(existing_id) = self.posted_message_ids.get(ix) {
                let changed = self.last_sent_chunks.get(ix) != Some(chunk) || !embeds.is_empty();
                if changed {
                    let _ = api
                        .webhook_edit(&self.thread_id, existing_id, chunk, &embeds)
                        .await;
                }
            } else if let Ok(msg_id) = api
                .webhook_send(&self.thread_id, chunk, &embeds, None)
                .await
            {
                self.posted_message_ids.push(msg_id);
            }
        }
        self.last_sent_chunks = chunks;
        self.dirty = false;
    }
}

/// Bidirectional bridge connecting `agent_core::SessionMultiplexer` and Discord.
pub struct DiscordBridgeService {
    config: DiscordBridgeConfig,
    api: Arc<dyn DiscordApi>,
    registry: ProviderRegistry,
    sessions_by_id: Arc<Mutex<HashMap<SessionId, Arc<BridgedSession>>>>,
    sessions_by_thread: Arc<Mutex<HashMap<DiscordId, SessionId>>>,
    approval_cards: Arc<Mutex<HashMap<(SessionId, ToolCallId), ApprovalCardRecord>>>,
    tasks: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>,
}

impl DiscordBridgeService {
    pub fn new(
        config: DiscordBridgeConfig,
        api: Arc<dyn DiscordApi>,
        registry: ProviderRegistry,
    ) -> Self {
        Self {
            config,
            api,
            registry,
            sessions_by_id: Arc::new(Mutex::new(HashMap::new())),
            sessions_by_thread: Arc::new(Mutex::new(HashMap::new())),
            approval_cards: Arc::new(Mutex::new(HashMap::new())),
            tasks: Arc::new(Mutex::new(Vec::new())),
        }
    }

    pub fn config(&self) -> &DiscordBridgeConfig {
        &self.config
    }

    /// Returns the mapped Discord thread ID for `session_id`, if attached.
    pub fn thread_for_session(&self, session_id: &SessionId) -> Option<DiscordId> {
        self.sessions_by_id
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(session_id)
            .map(|s| s.thread_id.clone())
    }

    /// Returns the mapped `SessionId` for a Discord thread, if any.
    pub fn session_for_thread(&self, thread_id: &DiscordId) -> Option<SessionId> {
        self.sessions_by_thread
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(thread_id)
            .cloned()
    }

    /// Attaches a [`SessionMultiplexer`] to a newly created Discord thread and
    /// spawns the 1.2 s rate-limit-coalesced outbound fan-out pump.
    pub async fn attach_session(
        &self,
        mux: Arc<SessionMultiplexer>,
        workspace_name: impl Into<String>,
    ) -> Result<DiscordId, String> {
        let workspace_name = workspace_name.into();
        let session_id = mux.id().clone();
        let short_id: String = session_id.as_str().chars().take(8).collect();
        let thread_title = format!(
            "[{}] {} ({})",
            mux.provider_kind(),
            workspace_name,
            short_id
        );
        let thread_id = self
            .api
            .create_thread(&self.config.parent_channel_id, &thread_title)
            .await?;

        let bridged = Arc::new(BridgedSession {
            thread_id: thread_id.clone(),
            workspace_name,
            mux: mux.clone(),
            active_turn: Mutex::new(None),
        });
        self.sessions_by_id
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(session_id.clone(), bridged.clone());
        self.sessions_by_thread
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(thread_id.clone(), session_id.clone());

        let mut rx = mux.subscribe();
        let api = self.api.clone();
        let approval_cards = self.approval_cards.clone();
        let debounce = self.config.debounce_interval;
        let tid_clone = thread_id.clone();

        let handle = tokio::spawn(async move {
            let mut acc = DiscordTurnAccumulator::new(tid_clone.clone());
            let mut tick = tokio::time::interval(debounce);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

            loop {
                tokio::select! {
                    _ = tick.tick() => {
                        acc.flush(api.as_ref(), None).await;
                    }
                    msg = rx.recv() => {
                        match msg {
                            Ok(item) => {
                                handle_outbound_item(
                                    &session_id,
                                    &bridged,
                                    item,
                                    &mut acc,
                                    api.as_ref(),
                                    &approval_cards,
                                ).await;
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                                acc.flush(api.as_ref(), None).await;
                                break;
                            }
                        }
                    }
                }
            }
        });
        self.tasks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(handle);
        Ok(thread_id)
    }

    /// Processes one inbound Discord Gateway event (message reply, approval
    /// button click, or `/session` slash command), enforcing `allowed_user_ids`.
    pub async fn handle_gateway_event(&self, event: GatewayEvent) -> Result<(), String> {
        match event {
            GatewayEvent::MessageCreate {
                thread_id,
                author_id,
                is_bot,
                content,
                attachments,
                ..
            } => {
                if is_bot || !self.config.is_authorized(author_id) {
                    return Ok(());
                }
                let Some(session_id) = self.session_for_thread(&thread_id) else {
                    return Ok(());
                };
                let bridged = self
                    .sessions_by_id
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .get(&session_id)
                    .cloned();
                let Some(bridged) = bridged else {
                    return Ok(());
                };

                let mut prompt = UserPrompt::text(content);
                for att in attachments {
                    if att.content_type.starts_with("image/") {
                        if let Ok(bytes) = self.api.download_attachment(&att.url).await {
                            prompt.attachments.push(Attachment::Image {
                                mime_type: att.content_type,
                                bytes: Arc::from(bytes),
                            });
                        }
                    }
                }
                if prompt.text.trim().is_empty() && prompt.attachments.is_empty() {
                    return Ok(());
                }
                bridged
                    .mux
                    .submit_turn("discord", prompt)
                    .await
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            }

            GatewayEvent::ApprovalButton {
                interaction_id,
                interaction_token,
                thread_id,
                message_id,
                user_id,
                user_name,
                session_id,
                call_id,
                decision,
            } => {
                if !self.config.is_authorized(user_id) {
                    // Unauthorized users are silently ignored without acknowledgment.
                    return Ok(());
                }
                let bridged = self
                    .sessions_by_id
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .get(&session_id)
                    .cloned();
                let Some(bridged) = bridged else {
                    let _ = self
                        .api
                        .ack_interaction(
                            &interaction_id,
                            &interaction_token,
                            Some("Session is no longer active."),
                        )
                        .await;
                    return Ok(());
                };

                bridged
                    .mux
                    .respond_approval("discord", call_id.clone(), decision)
                    .await
                    .map_err(|e| e.to_string())?;

                let banner = format!("{decision:?} by @{user_name} in Discord");
                let updated = {
                    let mut map = self
                        .approval_cards
                        .lock()
                        .unwrap_or_else(|p| p.into_inner());
                    if let Some(card) = map.get_mut(&(session_id.clone(), call_id.clone())) {
                        card.resolved = true;
                        Some(build_approval_message_payload(
                            &card.session_id,
                            &card.call_id,
                            &card.tool_name,
                            &card.arguments,
                            card.preview_diff.as_ref(),
                            Some(&banner),
                        ))
                    } else {
                        None
                    }
                };
                if let Some(payload) = updated {
                    let _ = self
                        .api
                        .bot_edit_message(&thread_id, &message_id, &payload)
                        .await;
                }
                let _ = self
                    .api
                    .ack_interaction(&interaction_id, &interaction_token, None)
                    .await;
                Ok(())
            }

            GatewayEvent::SlashCommand {
                interaction_id,
                interaction_token,
                channel_id,
                user_id,
                command,
            } => {
                if !self.config.is_authorized(user_id) {
                    return Ok(());
                }
                let reply = match command {
                    SessionSlashCommand::New { provider }
                    | SessionSlashCommand::Switch { provider } => {
                        let cfg = SessionConfig::new(&self.config.default_workspace);
                        match self.registry.open_session(provider, cfg, None).await {
                            Ok(session) => {
                                let mux = Arc::new(SessionMultiplexer::new(session));
                                let ws_name = self
                                    .config
                                    .default_workspace
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .unwrap_or("workspace")
                                    .to_owned();
                                match self.attach_session(mux, ws_name).await {
                                    Ok(tid) => {
                                        format!("Opened {provider} session in thread <#{tid}>.")
                                    }
                                    Err(err) => format!("Failed creating Discord thread: {err}"),
                                }
                            }
                            Err(err) => format!("Failed opening {provider} session: {err}"),
                        }
                    }
                    SessionSlashCommand::Cancel => {
                        if let Some(sid) = self.session_for_thread(&channel_id) {
                            let bridged = self
                                .sessions_by_id
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .get(&sid)
                                .cloned();
                            if let Some(b) = bridged {
                                let turn = b
                                    .active_turn
                                    .lock()
                                    .unwrap_or_else(|p| p.into_inner())
                                    .clone();
                                if let Some(tid) = turn {
                                    let _ = b.mux.cancel_turn(&tid).await;
                                    "Cancellation requested for active turn.".into()
                                } else {
                                    "No active turn in this thread.".into()
                                }
                            } else {
                                "Session not found.".into()
                            }
                        } else {
                            "Run `/session cancel` inside a mapped session thread.".into()
                        }
                    }
                    SessionSlashCommand::Status => {
                        let count = self
                            .sessions_by_id
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .len();
                        let providers: Vec<String> = self
                            .registry
                            .list()
                            .into_iter()
                            .map(|p| p.display_name)
                            .collect();
                        format!(
                            "Active sessions: {count} · Registered providers: {}",
                            providers.join(", ")
                        )
                    }
                };
                let _ = self
                    .api
                    .ack_interaction(&interaction_id, &interaction_token, Some(&reply))
                    .await;
                Ok(())
            }
        }
    }

    pub fn shutdown(&self) {
        for handle in self
            .tasks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .drain(..)
        {
            handle.abort();
        }
    }
}

async fn handle_outbound_item(
    session_id: &SessionId,
    bridged: &Arc<BridgedSession>,
    item: MultiplexedItem,
    acc: &mut DiscordTurnAccumulator,
    api: &dyn DiscordApi,
    approval_cards: &Arc<Mutex<HashMap<(SessionId, ToolCallId), ApprovalCardRecord>>>,
) {
    match item {
        MultiplexedItem::PromptSubmitted { source, prompt } => {
            if source != "discord" {
                let text = format!("**[{source}]** {}", redact_secrets(&prompt.text));
                let _ = api.webhook_send(&bridged.thread_id, &text, &[], None).await;
            }
        }
        MultiplexedItem::ApprovalResolved {
            source,
            call_id,
            decision,
        } => {
            if source != "discord" {
                resolve_card_on_discord(
                    session_id,
                    &call_id,
                    &format!("Resolved in {source} ({decision:?})"),
                    api,
                    approval_cards,
                )
                .await;
            }
        }
        MultiplexedItem::StreamError(err) => {
            acc.flush(api, None).await;
            let text = format!(
                "**Stream Error [{}]:** {}",
                err.code,
                redact_secrets(&err.message)
            );
            let _ = api.webhook_send(&bridged.thread_id, &text, &[], None).await;
        }
        MultiplexedItem::Event(event) => match event {
            AgentEvent::TurnStarted { turn_id } => {
                *bridged
                    .active_turn
                    .lock()
                    .unwrap_or_else(|p| p.into_inner()) = Some(turn_id);
                acc.reset();
            }
            AgentEvent::ReasoningDelta { text, .. } => {
                acc.reasoning.push_str(&text);
                acc.dirty = true;
            }
            AgentEvent::MessageDelta { text, .. } => {
                acc.body.push_str(&text);
                acc.dirty = true;
            }
            AgentEvent::ToolCallRequested {
                call_id,
                tool_name,
                arguments,
                requires_approval,
                preview_diff,
                ..
            } => {
                acc.flush(api, None).await;
                if requires_approval {
                    let payload = build_approval_message_payload(
                        session_id,
                        &call_id,
                        &tool_name,
                        &arguments,
                        preview_diff.as_ref(),
                        None,
                    );
                    if let Ok(msg_id) = api.bot_send_message(&bridged.thread_id, &payload).await {
                        approval_cards
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .insert(
                                (session_id.clone(), call_id.clone()),
                                ApprovalCardRecord {
                                    thread_id: bridged.thread_id.clone(),
                                    message_id: msg_id,
                                    session_id: session_id.clone(),
                                    call_id,
                                    tool_name,
                                    arguments,
                                    preview_diff,
                                    resolved: false,
                                },
                            );
                    }
                }
            }
            AgentEvent::ToolCallCompleted {
                call_id, success, ..
            } => {
                // Race resolution: if GPUI (or session auto-approve) resolved the tool
                // before Discord did, disable the Discord approval buttons cleanly.
                let banner = if success {
                    "Resolved in GPUI (Completed)"
                } else {
                    "Resolved in GPUI (Denied / Failed)"
                };
                resolve_card_on_discord(session_id, &call_id, banner, api, approval_cards).await;
            }
            AgentEvent::ArtifactUpdated { path, summary, .. } => {
                acc.flush(api, None).await;
                let embed = build_artifact_embed(&path, &summary);
                let scrubbed_summary = redact_secrets(&summary);
                let attachment =
                    (scrubbed_summary.len() > MAX_INLINE_DIFF_CHARS).then(|| DiscordFileUpload {
                        filename: format!(
                            "{}.diff",
                            path.file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("artifact")
                        ),
                        bytes: scrubbed_summary.into_bytes(),
                    });
                let _ = api
                    .webhook_send(&bridged.thread_id, "", &[embed], attachment)
                    .await;
            }
            AgentEvent::UsageUpdated {
                input_tokens,
                output_tokens,
                ..
            } => {
                acc.input_tokens = input_tokens;
                acc.output_tokens = output_tokens;
            }
            AgentEvent::TurnCompleted { stop_reason, .. } => {
                *bridged
                    .active_turn
                    .lock()
                    .unwrap_or_else(|p| p.into_inner()) = None;
                let footer = build_turn_footer_embed(
                    stop_reason,
                    acc.input_tokens,
                    acc.output_tokens,
                    acc.started_at.elapsed(),
                );
                acc.flush(api, Some(footer)).await;
                let _ = &bridged.workspace_name;
            }
            AgentEvent::Error {
                code,
                message,
                recoverable,
                ..
            } => {
                acc.flush(api, None).await;
                let note = format!(
                    "**Provider Error [{}]{}:** {}",
                    code,
                    if recoverable { " (retrying)" } else { "" },
                    redact_secrets(&message)
                );
                let _ = api.webhook_send(&bridged.thread_id, &note, &[], None).await;
            }
        },
    }
}

async fn resolve_card_on_discord(
    session_id: &SessionId,
    call_id: &ToolCallId,
    banner: &str,
    api: &dyn DiscordApi,
    approval_cards: &Arc<Mutex<HashMap<(SessionId, ToolCallId), ApprovalCardRecord>>>,
) {
    let pending_edit = {
        let mut map = approval_cards.lock().unwrap_or_else(|p| p.into_inner());
        match map.get_mut(&(session_id.clone(), call_id.clone())) {
            Some(card) if !card.resolved => {
                card.resolved = true;
                let payload = build_approval_message_payload(
                    &card.session_id,
                    &card.call_id,
                    &card.tool_name,
                    &card.arguments,
                    card.preview_diff.as_ref(),
                    Some(banner),
                );
                Some((card.thread_id.clone(), card.message_id.clone(), payload))
            }
            _ => None,
        }
    };
    if let Some((thread_id, msg_id, payload)) = pending_edit {
        let _ = api.bot_edit_message(&thread_id, &msg_id, &payload).await;
    }
}
