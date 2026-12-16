//! End-to-end tests for `agent-bridge-discord`:
//! - Secret redaction on diffs, tokens, webhooks, and env vars
//! - Code-fence-preserving 2,000-char chunking
//! - Allowlist enforcement (unauthorized messages & button taps silently ignored)
//! - Bidirectional thread prompt -> MockAgentProvider -> debounced webhook edit
//! - Interactive approval button round-trip & GPUI-first race resolution
//! - `/session new` and `/session status` slash commands

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_bridge_discord::{
    chunk_discord_message, decode_approval_custom_id, encode_approval_custom_id,
    parse_gateway_dispatch, redact_secrets, DiscordApi, DiscordBridgeConfig, DiscordBridgeService,
    DiscordFileUpload, DiscordId, DISCORD_MAX_MESSAGE_CHARS,
};
use agent_core::{
    AgentEvent, AgentProvider, ApprovalDecision, MockAgentProvider, MockStep, MockTurnScript,
    MultiplexedItem, ProviderKind, ProviderRegistry, SessionConfig, SessionId, SessionMultiplexer,
    StopReason, ToolCallId, UnifiedDiff, UserPrompt,
};
use async_trait::async_trait;
use serde_json::{json, Value};

type WebhookCall = (DiscordId, DiscordId, String, Vec<Value>);

#[derive(Default)]
struct MockDiscordApi {
    seq: AtomicU64,
    threads: Mutex<Vec<(DiscordId, String)>>,
    webhook_posts: Mutex<Vec<WebhookCall>>,
    webhook_edits: Mutex<Vec<WebhookCall>>,
    bot_posts: Mutex<Vec<(DiscordId, DiscordId, Value)>>,
    bot_edits: Mutex<Vec<(DiscordId, DiscordId, Value)>>,
    acks: Mutex<Vec<(String, Option<String>)>>,
}

impl MockDiscordApi {
    fn next_id(&self, prefix: &str) -> DiscordId {
        let n = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        DiscordId(format!("{prefix}-{n}"))
    }
}

#[async_trait]
impl DiscordApi for MockDiscordApi {
    async fn create_thread(
        &self,
        _parent_channel_id: &DiscordId,
        name: &str,
    ) -> Result<DiscordId, String> {
        let id = self.next_id("thread");
        self.threads
            .lock()
            .unwrap()
            .push((id.clone(), name.to_owned()));
        Ok(id)
    }

    async fn webhook_send(
        &self,
        thread_id: &DiscordId,
        content: &str,
        embeds: &[Value],
        _attachment: Option<DiscordFileUpload>,
    ) -> Result<DiscordId, String> {
        let id = self.next_id("wh-msg");
        self.webhook_posts.lock().unwrap().push((
            thread_id.clone(),
            id.clone(),
            content.to_owned(),
            embeds.to_vec(),
        ));
        Ok(id)
    }

    async fn webhook_edit(
        &self,
        thread_id: &DiscordId,
        message_id: &DiscordId,
        content: &str,
        embeds: &[Value],
    ) -> Result<(), String> {
        self.webhook_edits.lock().unwrap().push((
            thread_id.clone(),
            message_id.clone(),
            content.to_owned(),
            embeds.to_vec(),
        ));
        Ok(())
    }

    async fn bot_send_message(
        &self,
        thread_id: &DiscordId,
        payload: &Value,
    ) -> Result<DiscordId, String> {
        let id = self.next_id("bot-msg");
        self.bot_posts
            .lock()
            .unwrap()
            .push((thread_id.clone(), id.clone(), payload.clone()));
        Ok(id)
    }

    async fn bot_edit_message(
        &self,
        thread_id: &DiscordId,
        message_id: &DiscordId,
        payload: &Value,
    ) -> Result<(), String> {
        self.bot_edits.lock().unwrap().push((
            thread_id.clone(),
            message_id.clone(),
            payload.clone(),
        ));
        Ok(())
    }

    async fn ack_interaction(
        &self,
        interaction_id: &str,
        _interaction_token: &str,
        ephemeral_text: Option<&str>,
    ) -> Result<(), String> {
        self.acks
            .lock()
            .unwrap()
            .push((interaction_id.to_owned(), ephemeral_text.map(str::to_owned)));
        Ok(())
    }

    async fn download_attachment(&self, _url: &str) -> Result<Vec<u8>, String> {
        Ok(vec![0x89, b'P', b'N', b'G'])
    }
}

#[test]
fn secret_redactor_scrubs_keys_tokens_webhooks_and_env_vars() {
    let raw = "\
OPENAI_API_KEY=sk-proj-abcdefghijklmnopqrstuvwxyz123456
GITHUB=ghp_1234567890abcdefghij1234567890abcdef
Authorization: Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.payload.sig
Webhook: https://discord.com/api/webhooks/123456789/AbCdEfGhIjKlMnOpQrStUvWxYz
AWS=AKIAIOSFODNN7EXAMPLE
CUSTOM_SECRET=\"super_secret_password_99\"
-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEA...\n-----END RSA PRIVATE KEY-----";

    let clean = redact_secrets(raw);
    assert!(!clean.contains("sk-proj-"));
    assert!(!clean.contains("ghp_123456"));
    assert!(!clean.contains("eyJhbGciOi"));
    assert!(!clean.contains("AbCdEfGhIj"));
    assert!(!clean.contains("AKIAIOSFODNN7EXAMPLE"));
    assert!(!clean.contains("super_secret_password_99"));
    assert!(!clean.contains("MIIEpAIBAAKCAQEA"));
    assert!(clean.contains("CUSTOM_SECRET=[REDACTED]"));
}

#[test]
fn chunker_respects_2000_char_cap_and_reopens_code_fences() {
    let mut text = String::from("Intro paragraph.\n\n```rust\n");
    for i in 0..120 {
        text.push_str(&format!("let line_{i} = \"some_long_rust_value_{i}\";\n"));
    }
    text.push_str("```\nConclusion.");

    let chunks = chunk_discord_message(&text, DISCORD_MAX_MESSAGE_CHARS);
    assert!(chunks.len() >= 2);
    for (ix, chunk) in chunks.iter().enumerate() {
        assert!(
            chunk.chars().count() <= DISCORD_MAX_MESSAGE_CHARS,
            "chunk {ix} exceeded 2000 chars: {}",
            chunk.chars().count()
        );
        // Every chunk must have balanced triple-backtick fences.
        let fence_count = chunk.matches("```").count();
        assert_eq!(
            fence_count % 2,
            0,
            "chunk {ix} has unbalanced code fences ({fence_count}):\n{chunk}"
        );
    }
    assert!(chunks[1].starts_with("```rust\n"));
}

#[test]
fn approval_custom_id_roundtrips() {
    let sid = SessionId::from("sess-42");
    let cid = ToolCallId::from("call-9");
    for dec in [
        ApprovalDecision::ApproveOnce,
        ApprovalDecision::ApproveForSession,
        ApprovalDecision::Deny,
    ] {
        let encoded = encode_approval_custom_id(&sid, &cid, dec);
        assert!(encoded.len() <= 100);
        let decoded = decode_approval_custom_id(&encoded).unwrap();
        assert_eq!(decoded, (sid.clone(), cid.clone(), dec));
    }
}

#[tokio::test]
async fn bidirectional_discord_approval_allowlist_and_gpui_sync() {
    let mock_provider = MockAgentProvider::new(ProviderKind::CodexCli);
    mock_provider.enqueue_turn(MockTurnScript::new(vec![
        MockStep::ReasoningDelta("Reviewing deployment diff…".into()),
        MockStep::ToolCall {
            call_id: Some(ToolCallId::from("call-approve-1")),
            tool_name: "apply_patch".into(),
            arguments: json!({"token": "sk-proj-secret1234567890abcdef", "path": "src/main.rs"}),
            requires_approval: true,
            preview_diff: Some(UnifiedDiff {
                path: PathBuf::from("src/main.rs"),
                patch: "+const SECRET_TOKEN = \"ghp_1234567890abcdefghij1234567890\";\n".into(),
            }),
            approved_output: json!({"applied": true}),
            denied_output: json!({"denied": true}),
        },
        MockStep::MessageDelta("Patch applied cleanly!".into()),
        MockStep::UsageUpdated {
            input_tokens: 90,
            output_tokens: 30,
        },
    ]));

    let registry = ProviderRegistry::new();
    registry.register(mock_provider.clone());
    let session = mock_provider
        .open_session(SessionConfig::new("."), None)
        .await
        .unwrap();
    let mux = Arc::new(SessionMultiplexer::new(session));
    let mut gpui_rx = mux.subscribe();

    let api = Arc::new(MockDiscordApi::default());
    let cfg =
        DiscordBridgeConfig::new("chan-1", ".", [42_u64]).with_debounce(Duration::from_millis(20));
    // Verify Debug redacts secrets.
    let mut cfg_with_secrets = cfg.clone();
    cfg_with_secrets.bot_token = Some("super-secret-bot-token".into());
    assert!(!format!("{cfg_with_secrets:?}").contains("super-secret-bot-token"));

    let bridge = DiscordBridgeService::new(cfg, api.clone(), registry);
    let thread_id = bridge
        .attach_session(mux.clone(), "VelumCode")
        .await
        .unwrap();

    // 1. Unauthorized Discord user reply is silently ignored.
    let unauth_msg = parse_gateway_dispatch(&json!({
        "op": 0,
        "t": "MESSAGE_CREATE",
        "d": {
            "channel_id": thread_id.as_str(),
            "author": { "id": "999999", "username": "intruder", "bot": false },
            "content": "pwn the repo",
            "attachments": []
        }
    }))
    .unwrap();
    bridge.handle_gateway_event(unauth_msg).await.unwrap();
    tokio::time::sleep(Duration::from_millis(25)).await;
    assert!(api.bot_posts.lock().unwrap().is_empty());

    // 2. Allowlisted user sends a prompt in the Discord thread.
    let auth_msg = parse_gateway_dispatch(&json!({
        "op": 0,
        "t": "MESSAGE_CREATE",
        "d": {
            "channel_id": thread_id.as_str(),
            "author": { "id": "42", "username": "owner", "bot": false },
            "content": "apply the patch",
            "attachments": [{ "filename": "shot.png", "content_type": "image/png", "url": "https://cdn.example/shot.png" }]
        }
    }))
    .unwrap();
    bridge.handle_gateway_event(auth_msg).await.unwrap();

    // Wait for Discord approval card to be posted by the Bot API.
    let (card_msg_id, card_payload) = {
        let mut found = None;
        for _ in 0..40 {
            if let Some((_, mid, payload)) = api.bot_posts.lock().unwrap().first().cloned() {
                found = Some((mid, payload));
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        found.expect("Discord approval card must be posted")
    };
    let card_json = card_payload.to_string();
    assert!(
        !card_json.contains("sk-proj-secret"),
        "tool arg secret must be redacted"
    );
    assert!(
        !card_json.contains("ghp_123456"),
        "diff secret must be redacted"
    );

    // 3. Unauthorized user clicking Approve button is silently ignored.
    let custom_id = encode_approval_custom_id(
        mux.id(),
        &ToolCallId::from("call-approve-1"),
        ApprovalDecision::ApproveOnce,
    );
    let unauth_click = parse_gateway_dispatch(&json!({
        "op": 0,
        "t": "INTERACTION_CREATE",
        "d": {
            "id": "int-unauth",
            "token": "tok-unauth",
            "type": 3,
            "channel_id": thread_id.as_str(),
            "message": { "id": card_msg_id.as_str() },
            "member": { "user": { "id": "999999", "username": "intruder" } },
            "data": { "custom_id": custom_id }
        }
    }))
    .unwrap();
    bridge.handle_gateway_event(unauth_click).await.unwrap();
    assert!(api.acks.lock().unwrap().is_empty());

    // 4. Allowlisted user clicks Approve Once on Discord -> unblocks turn & updates GPUI.
    let auth_click = parse_gateway_dispatch(&json!({
        "op": 0,
        "t": "INTERACTION_CREATE",
        "d": {
            "id": "int-ok",
            "token": "tok-ok",
            "type": 3,
            "channel_id": thread_id.as_str(),
            "message": { "id": card_msg_id.as_str() },
            "member": { "user": { "id": "42", "username": "owner" } },
            "data": { "custom_id": custom_id }
        }
    }))
    .unwrap();
    bridge.handle_gateway_event(auth_click).await.unwrap();

    // GPUI subscriber observes the Discord-submitted prompt, approval, and TurnCompleted.
    let mut saw_done = false;
    while let Ok(Ok(item)) = tokio::time::timeout(Duration::from_secs(2), gpui_rx.recv()).await {
        if matches!(
            item,
            MultiplexedItem::Event(AgentEvent::TurnCompleted {
                stop_reason: StopReason::EndTurn,
                ..
            })
        ) {
            saw_done = true;
            break;
        }
    }
    assert!(saw_done);

    // Wait briefly for final webhook flush and verify approval card buttons were disabled.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!api.bot_edits.lock().unwrap().is_empty());
    let edited_card = &api.bot_edits.lock().unwrap()[0].2;
    assert_eq!(
        edited_card["components"][0]["components"][0]["disabled"],
        true
    );
    let all_webhook_text: String = api
        .webhook_posts
        .lock()
        .unwrap()
        .iter()
        .map(|(_, _, c, _)| c.as_str())
        .chain(
            api.webhook_edits
                .lock()
                .unwrap()
                .iter()
                .map(|(_, _, c, _)| c.as_str()),
        )
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        all_webhook_text.contains("Patch applied cleanly!"),
        "progressive edit should contain final assistant text, got:\n{all_webhook_text}"
    );
    assert!(
        api.webhook_edits
            .lock()
            .unwrap()
            .iter()
            .any(|(_, _, _, embeds)| !embeds.is_empty()),
        "final turn flush should attach usage/stop-reason footer embed"
    );
    bridge.shutdown();
}

#[tokio::test]
async fn gpui_approval_first_marks_discord_card_resolved_in_gpui() {
    let mock_provider = MockAgentProvider::new(ProviderKind::Antigravity);
    mock_provider.enqueue_turn(MockTurnScript::new(vec![MockStep::ToolCall {
        call_id: Some(ToolCallId::from("call-race-1")),
        tool_name: "shell".into(),
        arguments: json!({"cmd": "cargo test"}),
        requires_approval: true,
        preview_diff: None,
        approved_output: json!({"exit_code": 0}),
        denied_output: json!({}),
    }]));

    let registry = ProviderRegistry::new();
    registry.register(mock_provider.clone());
    let session = mock_provider
        .open_session(SessionConfig::new("."), None)
        .await
        .unwrap();
    let mux = Arc::new(SessionMultiplexer::new(session));

    let api = Arc::new(MockDiscordApi::default());
    let cfg =
        DiscordBridgeConfig::new("chan-1", ".", [42_u64]).with_debounce(Duration::from_millis(20));
    let bridge = DiscordBridgeService::new(cfg, api.clone(), registry);
    let _thread = bridge
        .attach_session(mux.clone(), "VelumCode")
        .await
        .unwrap();

    let pump = mux
        .submit_turn("gpui", UserPrompt::text("run tests"))
        .await
        .unwrap();

    // Wait for Discord card to be posted, then resolve locally from GPUI first.
    for _ in 0..40 {
        if !api.bot_posts.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(api.bot_posts.lock().unwrap().len(), 1);

    mux.respond_approval(
        "gpui",
        ToolCallId::from("call-race-1"),
        ApprovalDecision::ApproveOnce,
    )
    .await
    .unwrap();
    pump.await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;

    let edits = api.bot_edits.lock().unwrap();
    assert!(
        !edits.is_empty(),
        "Discord card must be edited when GPUI resolves first"
    );
    let desc = edits[0].2["embeds"][0]["description"]
        .as_str()
        .unwrap_or("");
    assert!(desc.contains("Resolved in gpui"), "got description: {desc}");
    bridge.shutdown();
}

#[tokio::test]
async fn slash_commands_create_sessions_and_report_status() {
    let registry = ProviderRegistry::new();
    registry.register(MockAgentProvider::new(ProviderKind::Muse));
    registry.register(MockAgentProvider::new(ProviderKind::CodexCli));

    let api = Arc::new(MockDiscordApi::default());
    let cfg = DiscordBridgeConfig::new("chan-1", ".", [42_u64]);
    let bridge = DiscordBridgeService::new(cfg, api.clone(), registry);

    let new_cmd = parse_gateway_dispatch(&json!({
        "op": 0,
        "t": "INTERACTION_CREATE",
        "d": {
            "id": "int-slash-1",
            "token": "tok-1",
            "type": 2,
            "channel_id": "chan-1",
            "member": { "user": { "id": "42", "username": "owner" } },
            "data": {
                "name": "session",
                "options": [{
                    "name": "new",
                    "options": [{ "name": "provider", "value": "muse" }]
                }]
            }
        }
    }))
    .unwrap();
    bridge.handle_gateway_event(new_cmd).await.unwrap();
    assert_eq!(api.threads.lock().unwrap().len(), 1);
    assert!(api.threads.lock().unwrap()[0].1.starts_with("[Muse]"));

    let status_cmd = parse_gateway_dispatch(&json!({
        "op": 0,
        "t": "INTERACTION_CREATE",
        "d": {
            "id": "int-slash-2",
            "token": "tok-2",
            "type": 2,
            "channel_id": "chan-1",
            "member": { "user": { "id": "42", "username": "owner" } },
            "data": {
                "name": "session",
                "options": [{ "name": "status" }]
            }
        }
    }))
    .unwrap();
    bridge.handle_gateway_event(status_cmd).await.unwrap();
    let ack_text = api.acks.lock().unwrap().last().unwrap().1.clone().unwrap();
    assert!(ack_text.contains("Active sessions: 1"));
    bridge.shutdown();
}
