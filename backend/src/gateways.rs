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
    Email,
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
    /// OAuth email settings, only for `GatewayKind::Email` gateways.
    #[serde(default)]
    pub email: Option<crate::email::EmailConfig>,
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
            email: None,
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

/// Non-secret summary of a connected email gateway for MCP discovery and UI
/// account pickers.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EmailAccountSummary {
    pub gateway_id: String,
    pub name: String,
    pub provider: crate::email::EmailProvider,
    pub account_email: String,
    pub enabled: bool,
    pub running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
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
            // Browser email sign-in completes before the user ever needs the
            // shared "Add Gateway" name field, so derive the connected
            // account's name instead of discarding a finished OAuth login.
            match (&gw.kind, &gw.email) {
                (GatewayKind::Email, Some(email)) => {
                    gw.name = if email.account_email.trim().is_empty() {
                        format!("{} email", email.provider.label())
                    } else {
                        email.account_email.trim().to_string()
                    };
                }
                _ => return Err("Give the gateway a name.".into()),
            }
        }
        if gw.kind == GatewayKind::Email {
            let email = gw
                .email
                .as_ref()
                .ok_or("Add the email OAuth settings (provider, client_id, client_secret).")?;
            email.validate_connected()?;
            gw.secret = String::new();
        } else if gw.secret.trim().is_empty() {
            return Err("Provide a bot token or webhook URL.".into());
        }
        {
            let mut snap = self.config.lock().unwrap_or_else(|p| p.into_inner());
            if gw.id.trim().is_empty() && gw.kind == GatewayKind::Email {
                if let Some(new_email) = gw.email.as_ref() {
                    let acct = new_email.account_email.trim();
                    if !acct.is_empty() {
                        if let Some(existing) = snap.gateways.iter().find(|g| {
                            g.kind == GatewayKind::Email
                                && g.email.as_ref().is_some_and(|e| {
                                    e.provider == new_email.provider
                                        && e.account_email.trim().eq_ignore_ascii_case(acct)
                                })
                        }) {
                            gw.id = existing.id.clone();
                            if gw.bot_id.is_none() {
                                gw.bot_id = existing.bot_id.clone();
                            }
                            if !gw.mirror_team_room {
                                gw.mirror_team_room = existing.mirror_team_room;
                            }
                            if let (Some(dst), Some(src)) =
                                (gw.email.as_mut(), existing.email.as_ref())
                            {
                                if dst.seen_message_ids.is_empty() {
                                    dst.seen_message_ids = src.seen_message_ids.clone();
                                }
                            }
                        }
                    }
                }
            }
            if gw.id.trim().is_empty() {
                gw.id = format!("gw_{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
            }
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
        if gw.enabled && gw.kind == GatewayKind::Email {
            self.start_email_poller(gw.clone());
        }
        Ok(gw)
    }

    /// Return non-secret summaries of all connected email gateways.
    pub fn list_email_accounts(&self) -> Vec<EmailAccountSummary> {
        let cfg = self.snapshot();
        let statuses = self.statuses();
        cfg.gateways
            .into_iter()
            .filter(|g| g.kind == GatewayKind::Email)
            .filter_map(|g| {
                let email = g.email.as_ref()?;
                if email.validate_connected().is_err() {
                    return None;
                }
                let st = statuses.iter().find(|s| s.id == g.id);
                Some(EmailAccountSummary {
                    gateway_id: g.id,
                    name: g.name,
                    provider: email.provider,
                    account_email: email.account_email.clone(),
                    enabled: g.enabled,
                    running: st.is_some_and(|s| s.running),
                    last_error: st.and_then(|s| s.last_error.clone()),
                })
            })
            .collect()
    }

    fn format_available_email_accounts(
        accounts: &[&(GatewayConfig, crate::email::EmailConfig)],
    ) -> String {
        accounts
            .iter()
            .map(|(g, e)| {
                let acct = if e.account_email.trim().is_empty() {
                    g.name.as_str()
                } else {
                    e.account_email.as_str()
                };
                format!("{} ({}: {})", g.id, e.provider.label(), acct)
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn email_gateway(
        &self,
        gateway_id: &str,
    ) -> Result<(GatewayConfig, crate::email::EmailConfig), String> {
        let connected: Vec<(GatewayConfig, crate::email::EmailConfig)> = self
            .snapshot()
            .gateways
            .into_iter()
            .filter(|g| g.kind == GatewayKind::Email)
            .filter_map(|g| {
                let email = g.email.clone()?;
                if email.validate_connected().is_ok() {
                    Some((g, email))
                } else {
                    None
                }
            })
            .collect();

        if connected.is_empty() {
            return Err(
                "No connected email account found. Connect Gmail or Outlook in Settings -> Tools & MCP -> Gateways."
                    .into(),
            );
        }

        let needle = gateway_id.trim();
        let refs: Vec<&(GatewayConfig, crate::email::EmailConfig)> = connected.iter().collect();
        if needle.is_empty() {
            if connected.len() == 1 {
                return Ok(connected.into_iter().next().unwrap());
            }
            return Err(format!(
                "Multiple email accounts are connected. Specify `gateway_id` (or account email). Available: {}.",
                Self::format_available_email_accounts(&refs)
            ));
        }

        if let Some(found) = connected.iter().find(|(g, _)| g.id == needle) {
            return Ok(found.clone());
        }
        if let Some(found) = connected.iter().find(|(g, e)| {
            e.account_email.trim().eq_ignore_ascii_case(needle)
                || g.name.trim().eq_ignore_ascii_case(needle)
        }) {
            return Ok(found.clone());
        }
        let provider_matches: Vec<&(GatewayConfig, crate::email::EmailConfig)> = connected
            .iter()
            .filter(|(_, e)| e.provider.label().eq_ignore_ascii_case(needle))
            .collect();
        if provider_matches.len() == 1 {
            return Ok(provider_matches[0].clone());
        }
        if provider_matches.len() > 1 {
            return Err(format!(
                "Multiple {} accounts are connected. Specify one of: {}.",
                needle,
                Self::format_available_email_accounts(&provider_matches)
            ));
        }
        Err(format!(
            "Email gateway '{needle}' not found. Available connected accounts: {}.",
            Self::format_available_email_accounts(&refs)
        ))
    }

    /// Connect an email gateway: exchange the pasted OAuth code, fill the
    /// refresh token + account address from the provider, then save & poll.
    pub fn connect_email(&self, gw: GatewayConfig, code: &str) -> Result<GatewayConfig, String> {
        if gw.kind != GatewayKind::Email {
            return Err("Connect is only for email gateways.".into());
        }
        let email = gw
            .email
            .clone()
            .ok_or("Add the email OAuth settings (provider, client_id, client_secret).")?;
        email.validate_connect()?;
        let tokens = crate::email::exchange_code(&email, code)?;
        self.finish_email_connection(gw, tokens)
    }

    pub fn finish_email_connection(
        &self,
        mut gw: GatewayConfig,
        tokens: crate::email::TokenSet,
    ) -> Result<GatewayConfig, String> {
        if gw.kind != GatewayKind::Email {
            return Err("Connect is only for email gateways.".into());
        }
        let mut email = gw.email.clone().ok_or("Missing email settings.")?;
        email.refresh_token = tokens.refresh_token.ok_or(
            "The provider returned no refresh token. Revoke the app in your account, then connect again (consent must grant offline access).",
        )?;
        email.account_email = crate::email::fetch_account_email(&email, &tokens.access_token)?;
        gw.email = Some(email);
        self.save_gateway(gw)
    }

    pub fn list_email(
        &self,
        gateway_id: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<crate::email::EmailMessage>, String> {
        let (_, email) = self.email_gateway(gateway_id)?;
        crate::email::list_messages(&email, query, limit)
    }

    pub fn list_email_page(
        &self,
        gateway_id: &str,
        folder: Option<crate::email::EmailFolder>,
        query: &str,
        limit: usize,
        page_token: Option<&str>,
        include_body: bool,
    ) -> Result<crate::email::EmailListPage, String> {
        let (gw, email) = self.email_gateway(gateway_id)?;
        let mut page = crate::email::list_messages_page(
            &email,
            folder,
            query,
            limit,
            page_token,
            include_body,
        )?;
        page.gateway_id = gw.id;
        if page.account_email.trim().is_empty() {
            page.account_email = gw.name;
        }
        Ok(page)
    }

    pub fn read_email(
        &self,
        gateway_id: &str,
        message_id: &str,
    ) -> Result<crate::email::EmailMessage, String> {
        let (_, email) = self.email_gateway(gateway_id)?;
        crate::email::get_message(&email, message_id)
    }

    pub fn read_email_opts(
        &self,
        gateway_id: &str,
        message_id: &str,
        max_body_chars: Option<usize>,
    ) -> Result<crate::email::EmailMessage, String> {
        let (_, email) = self.email_gateway(gateway_id)?;
        crate::email::get_message_opts(&email, message_id, max_body_chars)
    }

    pub fn read_email_thread(
        &self,
        gateway_id: &str,
        thread_id: &str,
        max_body_chars: Option<usize>,
    ) -> Result<Vec<crate::email::EmailMessage>, String> {
        let (_, email) = self.email_gateway(gateway_id)?;
        crate::email::get_thread(&email, thread_id, max_body_chars)
    }

    pub fn modify_email(
        &self,
        gateway_id: &str,
        message_id: &str,
        action: crate::email::EmailAction,
    ) -> Result<String, String> {
        let (gw, email) = self.email_gateway(gateway_id)?;
        crate::email::modify_message(&email, message_id, action)?;
        Ok(gw.id)
    }

    pub fn send_email(
        &self,
        gateway_id: &str,
        to: &str,
        subject: &str,
        body: &str,
    ) -> Result<String, String> {
        let (_, email) = self.email_gateway(gateway_id)?;
        crate::email::send_message(&email, to, subject, body)
    }

    pub fn send_email_opts(
        &self,
        gateway_id: &str,
        opts: &crate::email::SendEmailOptions,
    ) -> Result<(String, String), String> {
        let (gw, email) = self.email_gateway(gateway_id)?;
        let message_id = crate::email::send_message_opts(&email, opts)?;
        Ok((gw.id, message_id))
    }

    fn record_email_seen(&self, gateway_id: &str, new_ids: &[String]) {
        if new_ids.is_empty() {
            return;
        }
        let mut snap = self.config.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(gw) = snap.gateways.iter_mut().find(|g| g.id == gateway_id) {
            if let Some(email) = gw.email.as_mut() {
                for id in new_ids {
                    if !email.seen_message_ids.contains(id) {
                        email.seen_message_ids.push(id.clone());
                    }
                }
                let excess = email.seen_message_ids.len().saturating_sub(300);
                if excess > 0 {
                    email.seen_message_ids.drain(..excess);
                }
                let _ = self.save_locked(&snap);
            }
        }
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
                self.start_telegram_poller(gw.clone());
            }
            if gw.enabled && gw.kind == GatewayKind::Email {
                self.start_email_poller(gw);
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

    fn start_email_poller(&self, gw: GatewayConfig) {
        let Some(email_cfg) = gw.email.clone() else {
            return;
        };
        if email_cfg.validate_connected().is_err() {
            return;
        }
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
        // GatewayState lives in AppHandle state; the poller re-reads config
        // through a weak file snapshot each cycle instead of holding `self`.
        let gateway_id = gw.id.clone();
        let workspace = if gw.workspace.trim().is_empty() {
            crate::pty::home_dir().display().to_string()
        } else {
            gw.workspace.clone()
        };
        let bot_id = gw.bot_id.clone();
        let gw_name = gw.name.clone();
        std::thread::spawn(move || {
            let mut seen: Vec<String> = email_cfg.seen_message_ids.clone();
            let mut first = true;
            while !stop.load(Ordering::Relaxed) {
                match crate::email::list_messages(&email_cfg, "in:inbox is:unread", 10) {
                    Ok(messages) => {
                        let mut fresh_ids = Vec::new();
                        for msg in messages.iter().rev() {
                            if seen.contains(&msg.id) {
                                continue;
                            }
                            seen.push(msg.id.clone());
                            fresh_ids.push(msg.id.clone());
                            // First poll only seeds the seen set so connecting
                            // a gateway never floods the room with old mail.
                            if first {
                                continue;
                            }
                            if let Ok(mut ev) = last_event.lock() {
                                *ev = Some(format!(
                                    "{}: {}",
                                    msg.from,
                                    msg.subject.chars().take(60).collect::<String>()
                                ));
                            }
                            let text = format!(
                                "New email from {} \u{2014} {}\n\n{}",
                                msg.from,
                                msg.subject,
                                msg.body_text.chars().take(4000).collect::<String>()
                            );
                            crate::team::record(
                                &app,
                                &workspace,
                                "say",
                                &format!("email:{gateway_id}"),
                                &format!("Email \u{b7} {gw_name}"),
                                &text,
                                None,
                                None,
                                None,
                                bot_id.clone().into_iter().collect(),
                            );
                            if let Some(bot_id) = bot_id.as_deref() {
                                if let Ok(bot) = app.state::<crate::bots::Store>().get(bot_id) {
                                    let _ = crate::team::wake(
                                        &app,
                                        &workspace,
                                        &bot,
                                        &format!("email:{gateway_id}"),
                                        &format!("Email \u{b7} {gw_name}"),
                                        &text,
                                        0,
                                    );
                                }
                            }
                        }
                        if !fresh_ids.is_empty() {
                            if let Some(state) = app.try_state::<GatewayState>() {
                                state.record_email_seen(&gateway_id, &fresh_ids);
                            }
                        }
                        first = false;
                    }
                    Err(e) => {
                        if let Ok(mut err) = last_error.lock() {
                            *err = Some(e);
                        }
                    }
                }
                // Sleep in 1s slices so stop_gateway stays responsive.
                for _ in 0..45 {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    std::thread::sleep(Duration::from_secs(1));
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
        GatewayKind::Email => {
            // Plain-text gateway sends (Test / Team Room mirror) email the
            // connected account itself; addressed mail goes through
            // `send_email` / the `email_send` tool instead.
            let email = gw
                .email
                .as_ref()
                .ok_or("Email gateway has no OAuth settings configured.")?;
            let to = if email.account_email.trim().is_empty() {
                return Err(
                    "Connect the email gateway first so its account address is known.".into(),
                );
            } else {
                email.account_email.trim()
            };
            crate::email::send_message(email, to, "Velum notification", &trimmed_text)?;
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

    #[test]
    fn email_sign_in_saves_without_a_pretyped_gateway_name() {
        let dir = std::env::temp_dir().join(format!(
            "velum-gateways-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let path = dir.join("gateways.json");
        let state = GatewayState::load(AppHandle::new_unlocked(), path.clone());
        let gw = GatewayConfig {
            name: String::new(),
            kind: GatewayKind::Email,
            enabled: false,
            email: Some(crate::email::EmailConfig {
                provider: crate::email::EmailProvider::Gmail,
                client_id: "test-client".into(),
                refresh_token: "test-refresh".into(),
                account_email: "person@example.com".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let saved = state
            .save_gateway(gw)
            .expect("completed email sign-in must save without a pre-typed name");
        assert_eq!(saved.name, "person@example.com");
        assert!(path.exists(), "gateway must persist to gateways.json");
        let _ = std::fs::remove_dir_all(&dir);

        // Provider returned no account address: fall back to the provider.
        let dir = std::env::temp_dir().join(format!(
            "velum-gateways-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let state = GatewayState::load(AppHandle::new_unlocked(), dir.join("gateways.json"));
        let gw = GatewayConfig {
            kind: GatewayKind::Email,
            enabled: false,
            email: Some(crate::email::EmailConfig {
                provider: crate::email::EmailProvider::Gmail,
                client_id: "test-client".into(),
                refresh_token: "test-refresh".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let saved = state.save_gateway(gw).expect("fallback name must save");
        assert_eq!(saved.name, "Gmail email");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn email_sign_in_reconnect_updates_existing_account_instead_of_duplicating() {
        let dir = std::env::temp_dir().join(format!(
            "velum-gateways-reconnect-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let state = GatewayState::load(AppHandle::new_unlocked(), dir.join("gateways.json"));
        let first = state
            .save_gateway(GatewayConfig {
                kind: GatewayKind::Email,
                enabled: false,
                bot_id: Some("bot_1".into()),
                email: Some(crate::email::EmailConfig {
                    provider: crate::email::EmailProvider::Gmail,
                    client_id: "cid".into(),
                    refresh_token: "rt_old".into(),
                    account_email: "User@Example.com".into(),
                    seen_message_ids: vec!["m1".into()],
                    ..Default::default()
                }),
                ..Default::default()
            })
            .unwrap();
        let second = state
            .save_gateway(GatewayConfig {
                kind: GatewayKind::Email,
                enabled: false,
                email: Some(crate::email::EmailConfig {
                    provider: crate::email::EmailProvider::Gmail,
                    client_id: "cid".into(),
                    refresh_token: "rt_new".into(),
                    account_email: "user@example.com".into(),
                    ..Default::default()
                }),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(second.id, first.id);
        assert_eq!(state.snapshot().gateways.len(), 1);
        assert_eq!(second.bot_id.as_deref(), Some("bot_1"));
        assert_eq!(second.email.as_ref().unwrap().refresh_token, "rt_new");
        assert_eq!(
            second.email.as_ref().unwrap().seen_message_ids,
            vec!["m1".to_string()]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_gateway_json_without_email_field_still_loads() {
        let legacy = r#"{"id":"gw_1","name":"Team","kind":"discord","enabled":true,"workspace":"","bot_id":null,"secret":"https://example.invalid/hook","allowed_chats":[],"mirror_team_room":false}"#;
        let gw: GatewayConfig = serde_json::from_str(legacy).unwrap();
        assert_eq!(gw.kind, GatewayKind::Discord);
        assert!(gw.email.is_none());
        let email_kind: GatewayConfig =
            serde_json::from_str(r#"{"name":"Mail","kind":"email"}"#).unwrap();
        assert_eq!(email_kind.kind, GatewayKind::Email);
    }

    #[test]
    fn email_gateway_resolution_defaults_single_and_lists_multiple() {
        let dir = std::env::temp_dir().join(format!(
            "velum-gateways-resolve-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let state = GatewayState::load(AppHandle::new_unlocked(), dir.join("gateways.json"));
        assert!(state
            .email_gateway("")
            .unwrap_err()
            .contains("No connected email account"));

        let first = state
            .save_gateway(GatewayConfig {
                kind: GatewayKind::Email,
                enabled: false,
                email: Some(crate::email::EmailConfig {
                    provider: crate::email::EmailProvider::Gmail,
                    client_id: "cid".into(),
                    refresh_token: "rt1".into(),
                    account_email: "alice@gmail.com".into(),
                    ..Default::default()
                }),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(state.list_email_accounts().len(), 1);
        assert_eq!(state.email_gateway("").unwrap().0.id, first.id);
        assert_eq!(
            state.email_gateway("ALICE@GMAIL.COM").unwrap().0.id,
            first.id
        );
        assert_eq!(state.email_gateway("gmail").unwrap().0.id, first.id);

        let second = state
            .save_gateway(GatewayConfig {
                kind: GatewayKind::Email,
                enabled: false,
                email: Some(crate::email::EmailConfig {
                    provider: crate::email::EmailProvider::Outlook,
                    client_id: "cid2".into(),
                    refresh_token: "rt2".into(),
                    account_email: "bob@outlook.com".into(),
                    ..Default::default()
                }),
                ..Default::default()
            })
            .unwrap();
        let multi_err = state.email_gateway("").unwrap_err();
        assert!(multi_err.contains(&first.id) && multi_err.contains(&second.id));
        assert_eq!(state.email_gateway("outlook").unwrap().0.id, second.id);
        let missing_err = state.email_gateway("unknown").unwrap_err();
        assert!(missing_err.contains("alice@gmail.com") && missing_err.contains("bob@outlook.com"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
