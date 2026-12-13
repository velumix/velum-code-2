//! Omnichannel Messaging Gateways (Telegram long-polling, Discord & Slack webhooks)
//! and Inbound Event Webhooks (`/api/webhooks/{route_id}` with HMAC-SHA256 or
//! Bearer secret verification) that route directly into Velum Bots, Kanban, and Team Room.
use crate::AppHandle;
use ring::hmac;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GatewayKind {
    Telegram,
    Discord,
    Slack,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct GatewayConfig {
    pub id: String,
    pub name: String,
    pub kind: GatewayKind,
    pub enabled: bool,
    /// Workspace path routed for inbound messages & notifications.
    pub workspace: String,
    /// Target Velum Bot ID (if set, inbound messages wake this bot).
    pub bot_id: Option<String>,
    /// Bot API token (Telegram) or Incoming Webhook URL (Discord / Slack).
    pub secret: String,
    /// Allowed chat/channel IDs (empty = allow all for webhooks, or first paired chat for Telegram).
    pub allowed_chats: Vec<String>,
    /// Forward Team Room posts to this gateway automatically.
    pub mirror_team_room: bool,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            kind: GatewayKind::Discord,
            enabled: false,
            workspace: String::new(),
            bot_id: None,
            secret: String::new(),
            allowed_chats: Vec::new(),
            mirror_team_room: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebhookAction {
    TeamPost,
    WakeBot,
    CreateKanbanCard,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct WebhookRoute {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    /// Shared secret verified via `X-Velum-Signature` (HMAC-SHA256 hex) or `Authorization: Bearer <secret>`.
    pub secret: String,
    pub workspace: String,
    pub action: WebhookAction,
    pub bot_id: Option<String>,
    /// Prompt template; `{{payload}}` is replaced with the incoming body/JSON.
    pub template: String,
}

impl Default for WebhookRoute {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            enabled: true,
            secret: String::new(),
            workspace: String::new(),
            action: WebhookAction::TeamPost,
            bot_id: None,
            template: "Webhook event received:\n{{payload}}".into(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GatewaySnapshot {
    pub gateways: Vec<GatewayConfig>,
    pub webhooks: Vec<WebhookRoute>,
}

#[derive(Clone, Debug, Serialize)]
pub struct GatewayStatus {
    pub id: String,
    pub running: bool,
    pub last_event: Option<String>,
    pub last_error: Option<String>,
}

struct RuntimeSlot {
    stop: Arc<AtomicBool>,
    last_event: Arc<Mutex<Option<String>>>,
    last_error: Arc<Mutex<Option<String>>>,
}

pub struct GatewayState {
    path: PathBuf,
    app: AppHandle,
    config: Mutex<GatewaySnapshot>,
    runtimes: Mutex<HashMap<String, RuntimeSlot>>,
}

impl GatewayState {
    fn load(app: AppHandle, path: PathBuf) -> Self {
        let config = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<GatewaySnapshot>(&b).ok())
            .unwrap_or_default();
        Self {
            path,
            app,
            config: Mutex::new(config),
            runtimes: Mutex::new(HashMap::new()),
        }
    }

    pub fn snapshot(&self) -> GatewaySnapshot {
        self.config
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub fn statuses(&self) -> Vec<GatewayStatus> {
        let cfg = self.snapshot();
        let rt = self.runtimes.lock().unwrap_or_else(|p| p.into_inner());
        cfg.gateways
            .iter()
            .map(|g| match rt.get(&g.id) {
                Some(slot) => GatewayStatus {
                    id: g.id.clone(),
                    running: !slot.stop.load(Ordering::Relaxed),
                    last_event: slot.last_event.lock().ok().and_then(|v| v.clone()),
                    last_error: slot.last_error.lock().ok().and_then(|v| v.clone()),
                },
                None => GatewayStatus {
                    id: g.id.clone(),
                    running: false,
                    last_event: None,
                    last_error: None,
                },
            })
            .collect()
    }

    fn save_locked(&self, snap: &GatewaySnapshot) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        crate::storage::write_json(&self.path, snap)
    }

    pub fn save_gateway(&self, mut gw: GatewayConfig) -> Result<GatewayConfig, String> {
        if gw.name.trim().is_empty() {
            return Err("Give the gateway a name.".into());
        }
        if gw.secret.trim().is_empty() {
            return Err("Provide a bot token or webhook URL.".into());
        }
        if gw.id.trim().is_empty() {
            gw.id = format!("gw_{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        }
        {
            let mut snap = self.config.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(existing) = snap.gateways.iter_mut().find(|g| g.id == gw.id) {
                *existing = gw.clone();
            } else {
                snap.gateways.push(gw.clone());
            }
            self.save_locked(&snap)?;
        }
        self.stop_gateway(&gw.id);
        if gw.enabled && gw.kind == GatewayKind::Telegram {
            self.start_telegram_poller(gw.clone());
        }
        Ok(gw)
    }

    pub fn delete_gateway(&self, id: &str) -> Result<(), String> {
        self.stop_gateway(id);
        let mut snap = self.config.lock().unwrap_or_else(|p| p.into_inner());
        snap.gateways.retain(|g| g.id != id);
        self.save_locked(&snap)
    }

    pub fn save_webhook(&self, mut route: WebhookRoute) -> Result<WebhookRoute, String> {
        if route.name.trim().is_empty() {
            return Err("Give the webhook route a name.".into());
        }
        if route.id.trim().is_empty() {
            route.id = format!("wh_{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
        }
        if route.secret.trim().is_empty() {
            route.secret = uuid::Uuid::new_v4().simple().to_string();
        }
        let mut snap = self.config.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(existing) = snap.webhooks.iter_mut().find(|r| r.id == route.id) {
            *existing = route.clone();
        } else {
            snap.webhooks.push(route.clone());
        }
        self.save_locked(&snap)?;
        Ok(route)
    }

    pub fn delete_webhook(&self, id: &str) -> Result<(), String> {
        let mut snap = self.config.lock().unwrap_or_else(|p| p.into_inner());
        snap.webhooks.retain(|r| r.id != id);
        self.save_locked(&snap)
    }

    /// Send an outbound message to a configured Discord, Slack, or Telegram gateway.
    pub fn send_outbound(&self, gateway_id: &str, text: &str) -> Result<(), String> {
        let gw = self
            .snapshot()
            .gateways
            .into_iter()
            .find(|g| g.id == gateway_id)
            .ok_or_else(|| format!("Gateway '{gateway_id}' not found."))?;
        dispatch_outbound(&gw, text)
    }

    /// Broadcast a Team Room event to all enabled gateways with `mirror_team_room = true`.
    pub fn mirror_team_message(&self, workspace: &str, author: &str, text: &str) {
        let targets: Vec<GatewayConfig> = self
            .snapshot()
            .gateways
            .into_iter()
            .filter(|g| {
                g.enabled
                    && g.mirror_team_room
                    && (g.workspace.is_empty() || g.workspace.eq_ignore_ascii_case(workspace))
            })
            .collect();
        if targets.is_empty() {
            return;
        }
        let formatted = format!("**[Velum · {author}]** {text}");
        std::thread::spawn(move || {
            for gw in targets {
                let _ = dispatch_outbound(&gw, &formatted);
            }
        });
    }

    /// Verify and dispatch an incoming HTTP webhook payload by route ID.
    pub fn handle_inbound_webhook(
        &self,
        route_id: &str,
        bearer: Option<&str>,
        signature_hex: Option<&str>,
        raw_body: &[u8],
    ) -> Result<Value, String> {
        let route = self
            .snapshot()
            .webhooks
            .into_iter()
            .find(|r| r.id == route_id && r.enabled)
            .ok_or_else(|| "Webhook route not found or disabled.".to_string())?;

        if !verify_webhook_auth(&route.secret, bearer, signature_hex, raw_body) {
            return Err("Webhook signature or bearer token verification failed.".into());
        }

        let body_text = String::from_utf8_lossy(raw_body);
        let rendered = if route.template.contains("{{payload}}") {
            route.template.replace("{{payload}}", &body_text)
        } else {
            format!("{}\n{body_text}", route.template)
        };
        let workspace = if route.workspace.trim().is_empty() {
            crate::pty::home_dir().display().to_string()
        } else {
            route.workspace.clone()
        };

        match route.action {
            WebhookAction::TeamPost => {
                crate::team::record(
                    &self.app,
                    &workspace,
                    "say",
                    &format!("webhook:{}", route.id),
                    &format!("Webhook · {}", route.name),
                    &rendered,
                    None,
                    None,
                    None,
                    vec![],
                );
                Ok(json!({ "ok": true, "action": "team_post", "route": route.id }))
            }
            WebhookAction::WakeBot => {
                let bot_id = route
                    .bot_id
                    .as_deref()
                    .ok_or("Webhook route has no target bot_id configured.")?;
                let bot = self.app.state::<crate::bots::Store>().get(bot_id)?;
                crate::team::record(
                    &self.app,
                    &workspace,
                    "ask",
                    &format!("webhook:{}", route.id),
                    &format!("Webhook · {}", route.name),
                    &rendered,
                    None,
                    None,
                    None,
                    vec![bot.id.clone()],
                );
                crate::team::wake(
                    &self.app,
                    &workspace,
                    &bot,
                    &format!("webhook:{}", route.id),
                    &format!("Webhook · {}", route.name),
                    &rendered,
                    0,
                )?;
                Ok(json!({ "ok": true, "action": "wake_bot", "bot_id": bot.id }))
            }
            WebhookAction::CreateKanbanCard => {
                let title: String = rendered
                    .lines()
                    .next()
                    .unwrap_or("Webhook Task")
                    .chars()
                    .take(120)
                    .collect();
                crate::team::record(
                    &self.app,
                    &workspace,
                    "say",
                    &format!("webhook:{}", route.id),
                    &format!("Webhook · {}", route.name),
                    &format!("New task from webhook: {title}\n{rendered}"),
                    None,
                    Some(title.clone()),
                    None,
                    vec![],
                );
                Ok(json!({ "ok": true, "action": "create_kanban_card", "title": title }))
            }
        }
    }

    pub fn stop_gateway(&self, id: &str) {
        let mut rt = self.runtimes.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(slot) = rt.remove(id) {
            slot.stop.store(true, Ordering::Relaxed);
        }
    }

    pub fn start_enabled(&self) {
        for gw in self.snapshot().gateways {
            if gw.enabled && gw.kind == GatewayKind::Telegram {
                self.start_telegram_poller(gw);
            }
        }
    }

    pub fn shutdown(&self) {
        let mut rt = self.runtimes.lock().unwrap_or_else(|p| p.into_inner());
        for (_, slot) in rt.drain() {
            slot.stop.store(true, Ordering::Relaxed);
        }
    }

    fn start_telegram_poller(&self, gw: GatewayConfig) {
        let stop = Arc::new(AtomicBool::new(false));
        let last_event = Arc::new(Mutex::new(None::<String>));
        let last_error = Arc::new(Mutex::new(None::<String>));
        {
            let mut rt = self.runtimes.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(old) = rt.insert(
                gw.id.clone(),
                RuntimeSlot {
                    stop: Arc::clone(&stop),
                    last_event: Arc::clone(&last_event),
                    last_error: Arc::clone(&last_error),
                },
            ) {
                old.stop.store(true, Ordering::Relaxed);
            }
        }
        let app = self.app.clone();
        std::thread::spawn(move || {
            let Ok(client) = reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(35))
                .build()
            else {
                return;
            };
            let mut offset: i64 = 0;
            while !stop.load(Ordering::Relaxed) {
                let url = format!(
                    "https://api.telegram.org/bot{}/getUpdates?timeout=25&offset={offset}",
                    gw.secret.trim()
                );
                match client.get(&url).send().and_then(|r| r.text()) {
                    Ok(body) => {
                        if let Ok(val) = serde_json::from_str::<Value>(&body) {
                            if let Some(updates) = val["result"].as_array() {
                                for u in updates {
                                    if let Some(uid) = u["update_id"].as_i64() {
                                        offset = uid + 1;
                                    }
                                    let msg = &u["message"];
                                    let Some(text) = msg["text"].as_str() else {
                                        continue;
                                    };
                                    let chat_id = msg["chat"]["id"]
                                        .as_i64()
                                        .map(|n| n.to_string())
                                        .unwrap_or_default();
                                    if !gw.allowed_chats.is_empty()
                                        && !gw.allowed_chats.iter().any(|c| c == &chat_id)
                                    {
                                        continue;
                                    }
                                    let sender = msg["from"]["username"]
                                        .as_str()
                                        .or_else(|| msg["from"]["first_name"].as_str())
                                        .unwrap_or("Telegram");
                                    if let Ok(mut ev) = last_event.lock() {
                                        *ev = Some(format!(
                                            "@{sender}: {}",
                                            text.chars().take(60).collect::<String>()
                                        ));
                                    }
                                    let workspace = if gw.workspace.trim().is_empty() {
                                        crate::pty::home_dir().display().to_string()
                                    } else {
                                        gw.workspace.clone()
                                    };
                                    crate::team::record(
                                        &app,
                                        &workspace,
                                        "say",
                                        &format!("telegram:{chat_id}"),
                                        &format!("Telegram · {sender}"),
                                        text,
                                        None,
                                        None,
                                        None,
                                        gw.bot_id.clone().into_iter().collect(),
                                    );
                                    if let Some(bot_id) = gw.bot_id.as_deref() {
                                        if let Ok(bot) =
                                            app.state::<crate::bots::Store>().get(bot_id)
                                        {
                                            let _ = crate::team::wake(
                                                &app,
                                                &workspace,
                                                &bot,
                                                &format!("telegram:{chat_id}"),
                                                &format!("Telegram · {sender}"),
                                                text,
                                                0,
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Err(e) => {
                        if let Ok(mut err) = last_error.lock() {
                            *err = Some(e.to_string());
                        }
                        std::thread::sleep(Duration::from_secs(5));
                    }
                }
            }
        });
    }
}

pub fn dispatch_outbound(gw: &GatewayConfig, text: &str) -> Result<(), String> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?;
    let trimmed_text: String = text.chars().take(1900).collect();
    match gw.kind {
        GatewayKind::Discord => {
            let resp = client
                .post(gw.secret.trim())
                .header("Content-Type", "application/json")
                .body(json!({ "content": trimmed_text }).to_string())
                .send()
                .map_err(|e| format!("Discord webhook failed: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!("Discord webhook HTTP {}", resp.status()));
            }
            Ok(())
        }
        GatewayKind::Slack => {
            let resp = client
                .post(gw.secret.trim())
                .header("Content-Type", "application/json")
                .body(json!({ "text": trimmed_text }).to_string())
                .send()
                .map_err(|e| format!("Slack webhook failed: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!("Slack webhook HTTP {}", resp.status()));
            }
            Ok(())
        }
        GatewayKind::Telegram => {
            let chat_id = gw
                .allowed_chats
                .first()
                .ok_or("Add at least one Telegram chat ID in allowed_chats to send messages.")?;
            let url = format!(
                "https://api.telegram.org/bot{}/sendMessage",
                gw.secret.trim()
            );
            let resp = client
                .post(&url)
                .header("Content-Type", "application/json")
                .body(json!({ "chat_id": chat_id, "text": trimmed_text }).to_string())
                .send()
                .map_err(|e| format!("Telegram sendMessage failed: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!("Telegram API HTTP {}", resp.status()));
            }
            Ok(())
        }
    }
}

pub fn verify_webhook_auth(
    secret: &str,
    bearer: Option<&str>,
    signature_hex: Option<&str>,
    raw_body: &[u8],
) -> bool {
    if secret.is_empty() {
        return false;
    }
    if let Some(token) = bearer {
        if constant_time_eq(token.as_bytes(), secret.as_bytes()) {
            return true;
        }
    }
    if let Some(sig) = signature_hex {
        let hex = sig.strip_prefix("sha256=").unwrap_or(sig).trim();
        if let Some(sig_bytes) = decode_hex(hex) {
            let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
            return hmac::verify(&key, raw_body, &sig_bytes).is_ok();
        }
    }
    false
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn decode_hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    for pair in s.as_bytes().as_chunks::<2>().0 {
        let hi = (pair[0] as char).to_digit(16)?;
        let lo = (pair[1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

pub fn setup(app: &AppHandle) {
    let root = crate::paths::config_dir_override()
        .unwrap_or_else(|| app.path().app_config_dir().expect("app config directory"));
    let state = GatewayState::load(app.clone(), root.join("gateways.json"));
    state.start_enabled();
    app.manage(state);
}

pub fn shutdown(app: &AppHandle) {
    if let Some(state) = app.try_state::<GatewayState>() {
        state.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_hmac_sha256_and_bearer_webhook_auth() {
        let secret = "super-secret-key";
        let body = br#"{"event":"push","repo":"velum-code-2"}"#;
        let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
        let tag = hmac::sign(&key, body);
        let hex: String = tag.as_ref().iter().map(|b| format!("{b:02x}")).collect();

        assert!(verify_webhook_auth(
            secret,
            None,
            Some(&format!("sha256={hex}")),
            body
        ));
        assert!(verify_webhook_auth(secret, Some(secret), None, body));
        assert!(!verify_webhook_auth(secret, Some("wrong"), None, body));
        assert!(!verify_webhook_auth(
            secret,
            None,
            Some("sha256=deadbeef"),
            body
        ));
    }
}
