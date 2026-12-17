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
        let mut config = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<GatewaySnapshot>(&b).ok())
            .unwrap_or_default();
        decrypt_snapshot(&mut config);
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
        let on_disk = encrypt_snapshot(snap)?;
        crate::storage::write_json(&self.path, &on_disk)
    }

    fn update_email_refresh_token(&self, gateway_id: &str, new_refresh_token: &str) {
        let trimmed = new_refresh_token.trim();
        if trimmed.is_empty() {
            return;
        }
        let mut snap = self.config.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(gw) = snap.gateways.iter_mut().find(|g| g.id == gateway_id) {
            if let Some(email) = gw.email.as_mut() {
                if email.refresh_token != trimmed {
                    email.refresh_token = trimmed.to_string();
                    let _ = self.save_locked(&snap);
                }
            }
        }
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
        let (gw, mut email) = self.email_gateway(gateway_id)?;
        let prev_rt = email.refresh_token.clone();
        let res = crate::email::list_messages_mut(&mut email, query, limit);
        if email.refresh_token != prev_rt {
            self.update_email_refresh_token(&gw.id, &email.refresh_token);
        }
        res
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
        let (gw, mut email) = self.email_gateway(gateway_id)?;
        let prev_rt = email.refresh_token.clone();
        let res = crate::email::list_messages_page_mut(
            &mut email,
            folder,
            query,
            limit,
            page_token,
            include_body,
        );
        if email.refresh_token != prev_rt {
            self.update_email_refresh_token(&gw.id, &email.refresh_token);
        }
        let mut page = res?;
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
        self.read_email_opts(gateway_id, message_id, None)
    }

    pub fn read_email_opts(
        &self,
        gateway_id: &str,
        message_id: &str,
        max_body_chars: Option<usize>,
    ) -> Result<crate::email::EmailMessage, String> {
        let (gw, mut email) = self.email_gateway(gateway_id)?;
        let prev_rt = email.refresh_token.clone();
        let res = crate::email::get_message_opts_mut(&mut email, message_id, max_body_chars);
        if email.refresh_token != prev_rt {
            self.update_email_refresh_token(&gw.id, &email.refresh_token);
        }
        res
    }

    pub fn read_email_thread(
        &self,
        gateway_id: &str,
        thread_id: &str,
        max_body_chars: Option<usize>,
    ) -> Result<Vec<crate::email::EmailMessage>, String> {
        let (gw, mut email) = self.email_gateway(gateway_id)?;
        let prev_rt = email.refresh_token.clone();
        let res = crate::email::get_thread_mut(&mut email, thread_id, max_body_chars);
        if email.refresh_token != prev_rt {
            self.update_email_refresh_token(&gw.id, &email.refresh_token);
        }
        res
    }

    pub fn modify_email(
        &self,
        gateway_id: &str,
        message_id: &str,
        action: crate::email::EmailAction,
    ) -> Result<String, String> {
        let (gw, mut email) = self.email_gateway(gateway_id)?;
        let prev_rt = email.refresh_token.clone();
        let res = crate::email::modify_message_mut(&mut email, message_id, action);
        if email.refresh_token != prev_rt {
            self.update_email_refresh_token(&gw.id, &email.refresh_token);
        }
        res?;
        Ok(gw.id)
    }

    pub fn send_email(
        &self,
        gateway_id: &str,
        to: &str,
        subject: &str,
        body: &str,
    ) -> Result<String, String> {
        let (_, msg_id) = self.send_email_opts(
            gateway_id,
            &crate::email::SendEmailOptions {
                to: to.to_string(),
                subject: subject.to_string(),
                body: body.to_string(),
                ..Default::default()
            },
        )?;
        Ok(msg_id)
    }

    pub fn send_email_opts(
        &self,
        gateway_id: &str,
        opts: &crate::email::SendEmailOptions,
    ) -> Result<(String, String), String> {
        let (gw, mut email) = self.email_gateway(gateway_id)?;
        let prev_rt = email.refresh_token.clone();
        let res = crate::email::send_message_opts_mut(&mut email, opts);
        if email.refresh_token != prev_rt {
            self.update_email_refresh_token(&gw.id, &email.refresh_token);
        }
        let message_id = res?;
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
                    1,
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
                                                1,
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
        let Some(mut email_cfg) = gw.email.clone() else {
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
        let allowed_senders = gw.allowed_chats.clone();
        std::thread::spawn(move || {
            let mut seen: Vec<String> = email_cfg.seen_message_ids.clone();
            let mut first = true;
            while !stop.load(Ordering::Relaxed) {
                let prev_rt = email_cfg.refresh_token.clone();
                let poll = crate::email::list_messages_page_mut(
                    &mut email_cfg,
                    Some(crate::email::EmailFolder::Unread),
                    "",
                    10,
                    None,
                    true,
                );
                if email_cfg.refresh_token != prev_rt {
                    if let Some(state) = app.try_state::<GatewayState>() {
                        state.update_email_refresh_token(&gateway_id, &email_cfg.refresh_token);
                    }
                }
                match poll {
                    Ok(page) => {
                        let mut fresh_ids = Vec::new();
                        for msg in page.messages.iter().rev() {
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
                            let body = msg
                                .body_text
                                .as_deref()
                                .filter(|b| !b.trim().is_empty())
                                .unwrap_or(&msg.snippet);
                            let text = format!(
                                "New email from {} \u{2014} {}\n\n{}",
                                msg.from,
                                msg.subject,
                                body.chars().take(4000).collect::<String>()
                            );
                            let sender_allowed = email_sender_allowed(&allowed_senders, &msg.from);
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
                                if sender_allowed {
                                    bot_id.clone().into_iter().collect()
                                } else {
                                    Vec::new()
                                },
                            );
                            if sender_allowed {
                                if let Some(bot_id) = bot_id.as_deref() {
                                    if let Ok(bot) = app.state::<crate::bots::Store>().get(bot_id) {
                                        let _ = crate::team::wake(
                                            &app,
                                            &workspace,
                                            &bot,
                                            &format!("email:{gateway_id}"),
                                            &format!("Email \u{b7} {gw_name}"),
                                            &text,
                                            1,
                                        );
                                    }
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

const DPAPI_PREFIX: &str = "dpapi:";

#[cfg(windows)]
mod dpapi {
    use std::ffi::c_void;
    use std::ptr;

    const ENTROPY: &[u8] = b"velum-code-gateways-v1";
    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;
    const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    #[repr(C)]
    struct DataBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    #[link(name = "crypt32")]
    extern "system" {
        fn CryptProtectData(
            p_data_in: *const DataBlob,
            sz_data_descr: *const u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut c_void,
            p_prompt_struct: *mut c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;

        fn CryptUnprotectData(
            p_data_in: *const DataBlob,
            ppsz_data_descr: *mut *mut u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut c_void,
            p_prompt_struct: *mut c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
    }

    pub fn protect(plain: &[u8]) -> Result<Vec<u8>, String> {
        let len = u32::try_from(plain.len()).map_err(|_| "Gateway secret too large".to_owned())?;
        let input = DataBlob {
            cb_data: len,
            pb_data: plain.as_ptr() as *mut u8,
        };
        let entropy = DataBlob {
            cb_data: ENTROPY.len() as u32,
            pb_data: ENTROPY.as_ptr() as *mut u8,
        };
        let mut output = DataBlob {
            cb_data: 0,
            pb_data: ptr::null_mut(),
        };
        let ok = unsafe {
            CryptProtectData(
                &input,
                ptr::null(),
                &entropy,
                ptr::null_mut(),
                ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 || output.pb_data.is_null() {
            return Err("DPAPI CryptProtectData failed".to_owned());
        }
        let result =
            unsafe { std::slice::from_raw_parts(output.pb_data, output.cb_data as usize).to_vec() };
        unsafe { LocalFree(output.pb_data as *mut c_void) };
        Ok(result)
    }

    pub fn unprotect(cipher: &[u8]) -> Result<Vec<u8>, String> {
        let len = u32::try_from(cipher.len()).map_err(|_| "Ciphertext too large".to_owned())?;
        let input = DataBlob {
            cb_data: len,
            pb_data: cipher.as_ptr() as *mut u8,
        };
        let entropy = DataBlob {
            cb_data: ENTROPY.len() as u32,
            pb_data: ENTROPY.as_ptr() as *mut u8,
        };
        let mut output = DataBlob {
            cb_data: 0,
            pb_data: ptr::null_mut(),
        };
        let ok = unsafe {
            CryptUnprotectData(
                &input,
                ptr::null_mut(),
                &entropy,
                ptr::null_mut(),
                ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 || output.pb_data.is_null() {
            return Err("DPAPI CryptUnprotectData failed".to_owned());
        }
        let result =
            unsafe { std::slice::from_raw_parts(output.pb_data, output.cb_data as usize).to_vec() };
        unsafe { LocalFree(output.pb_data as *mut c_void) };
        Ok(result)
    }

    pub fn base64_encode(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
        for chunk in bytes.chunks(3) {
            let b0 = chunk[0] as u32;
            let b1 = *chunk.get(1).unwrap_or(&0) as u32;
            let b2 = *chunk.get(2).unwrap_or(&0) as u32;
            let n = (b0 << 16) | (b1 << 8) | b2;
            out.push(B64[(n >> 18) as usize & 63] as char);
            out.push(B64[(n >> 12) as usize & 63] as char);
            if chunk.len() > 1 {
                out.push(B64[(n >> 6) as usize & 63] as char);
            } else {
                out.push('=');
            }
            if chunk.len() > 2 {
                out.push(B64[n as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
        out
    }

    pub fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
        let clean: Vec<u8> = input
            .bytes()
            .filter(|b| !b.is_ascii_whitespace() && *b != b'=')
            .collect();
        let mut vals = Vec::with_capacity(clean.len());
        for b in &clean {
            let pos = B64
                .iter()
                .position(|c| c == b)
                .ok_or_else(|| "Invalid base64 character in DPAPI payload".to_owned())?;
            vals.push(pos as u8);
        }
        let mut out = Vec::with_capacity(vals.len() * 3 / 4);
        for chunk in vals.chunks(4) {
            if chunk.len() == 1 {
                return Err("Truncated base64 DPAPI payload".to_owned());
            }
            let shift = 6 * (4 - chunk.len());
            let n = chunk.iter().fold(0u32, |acc, v| (acc << 6) | *v as u32) << shift;
            out.push((n >> 16) as u8);
            if chunk.len() > 2 {
                out.push((n >> 8) as u8);
            }
            if chunk.len() > 3 {
                out.push(n as u8);
            }
        }
        Ok(out)
    }
}

fn encrypt_secret(value: &str) -> Result<String, String> {
    if value.is_empty() {
        return Ok(String::new());
    }
    #[cfg(windows)]
    {
        let protected = dpapi::protect(value.as_bytes())?;
        Ok(format!(
            "{DPAPI_PREFIX}{}",
            dpapi::base64_encode(&protected)
        ))
    }
    #[cfg(not(windows))]
    {
        Ok(value.to_string())
    }
}

fn decrypt_secret(value: &str) -> Result<String, String> {
    let Some(encoded) = value.strip_prefix(DPAPI_PREFIX) else {
        return Ok(value.to_string());
    };
    if encoded.is_empty() {
        return Ok(String::new());
    }
    #[cfg(windows)]
    {
        let raw = dpapi::base64_decode(encoded)?;
        let plain = dpapi::unprotect(&raw)?;
        String::from_utf8(plain).map_err(|e| format!("Invalid UTF-8 in gateway secret: {e}"))
    }
    #[cfg(not(windows))]
    {
        let _ = encoded;
        Err("DPAPI-encrypted gateway secrets require Windows to decrypt.".to_owned())
    }
}

fn encrypt_snapshot(snap: &GatewaySnapshot) -> Result<GatewaySnapshot, String> {
    let mut out = snap.clone();
    for gw in &mut out.gateways {
        gw.secret = encrypt_secret(&gw.secret)?;
        if let Some(email) = gw.email.as_mut() {
            email.refresh_token = encrypt_secret(&email.refresh_token)?;
            email.client_secret = encrypt_secret(&email.client_secret)?;
        }
    }
    for wh in &mut out.webhooks {
        wh.secret = encrypt_secret(&wh.secret)?;
    }
    Ok(out)
}

fn decrypt_snapshot(snap: &mut GatewaySnapshot) {
    let decode = |slot: &mut String| {
        if slot.starts_with(DPAPI_PREFIX) {
            match decrypt_secret(slot) {
                Ok(plain) => *slot = plain,
                Err(_) => slot.clear(),
            }
        }
    };
    for gw in &mut snap.gateways {
        decode(&mut gw.secret);
        if let Some(email) = gw.email.as_mut() {
            decode(&mut email.refresh_token);
            decode(&mut email.client_secret);
        }
    }
    for wh in &mut snap.webhooks {
        decode(&mut wh.secret);
    }
}

fn extract_sender_address(from: &str) -> String {
    if let (Some(lt), Some(gt)) = (from.rfind('<'), from.rfind('>')) {
        if lt < gt {
            let inner = from[lt + 1..gt].trim();
            if !inner.is_empty() {
                return inner.to_ascii_lowercase();
            }
        }
    }
    from.trim().to_ascii_lowercase()
}

/// Returns `true` if `allowed_chats` is empty (unrestricted) or `from` matches
/// at least one configured sender address or domain (case-insensitive).
pub fn email_sender_allowed(allowed_chats: &[String], from: &str) -> bool {
    let rules: Vec<String> = allowed_chats
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    if rules.is_empty() {
        return true;
    }
    let addr = extract_sender_address(from);
    if addr.is_empty() {
        return false;
    }
    rules.iter().any(|rule| {
        if rule.starts_with('@') {
            addr.ends_with(rule)
        } else if rule.contains('@') {
            addr == *rule
        } else if addr.contains('@') {
            addr.ends_with(&format!("@{rule}")) || addr.ends_with(&format!(".{rule}"))
        } else {
            addr.contains(rule)
        }
    })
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

    #[test]
    fn email_sender_allowlist_filters_addresses_and_domains() {
        // Empty allowlist permits all senders.
        assert!(email_sender_allowed(&[], "anyone@example.com"));
        assert!(email_sender_allowed(&["  ".into()], "anyone@example.com"));

        let allow = vec![
            "Alice@Example.com".into(),
            "@trusted.org".into(),
            "corp.io".into(),
        ];
        assert!(email_sender_allowed(&allow, "alice@example.com"));
        assert!(email_sender_allowed(&allow, "Alice <ALICE@EXAMPLE.COM>"));
        assert!(email_sender_allowed(&allow, "Bob <bob@trusted.org>"));
        assert!(email_sender_allowed(&allow, "ops@corp.io"));
        assert!(email_sender_allowed(&allow, "alerts@mail.corp.io"));

        // Non-matching senders and display-name spoofing must be rejected.
        assert!(!email_sender_allowed(&allow, "mallory@evil.com"));
        assert!(!email_sender_allowed(&allow, "bob@notcorp.io"));
        let spoof = "alice@example.com <attacker@evil.com>";
        assert!(!email_sender_allowed(&allow, spoof));
    }

    #[test]
    fn gateways_json_encrypts_secrets_at_rest_and_reads_legacy_plaintext() {
        let dir = std::env::temp_dir().join(format!(
            "velum-gateways-dpapi-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let path = dir.join("gateways.json");

        // Write a legacy plaintext gateways.json and verify transparent load.
        let legacy = GatewaySnapshot {
            gateways: vec![
                GatewayConfig {
                    id: "gw_tg".into(),
                    name: "Bot".into(),
                    kind: GatewayKind::Telegram,
                    enabled: false,
                    secret: "123456:legacy-telegram-token".into(),
                    ..Default::default()
                },
                GatewayConfig {
                    id: "gw_mail".into(),
                    name: "Mail".into(),
                    kind: GatewayKind::Email,
                    enabled: false,
                    email: Some(crate::email::EmailConfig {
                        provider: crate::email::EmailProvider::Gmail,
                        client_id: "cid".into(),
                        client_secret: "legacy-client-secret".into(),
                        refresh_token: "legacy-refresh-token".into(),
                        account_email: "me@example.com".into(),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            ],
            webhooks: vec![WebhookRoute {
                id: "wh_1".into(),
                name: "CI".into(),
                enabled: true,
                secret: "legacy-webhook-secret".into(),
                ..Default::default()
            }],
        };
        std::fs::create_dir_all(&dir).unwrap();
        crate::storage::write_json(&path, &legacy).unwrap();

        let loaded = GatewayState::load(AppHandle::new_unlocked(), path.clone());
        let snap = loaded.snapshot();
        assert_eq!(snap.gateways[0].secret, "123456:legacy-telegram-token");
        let mail = snap.gateways[1].email.as_ref().unwrap();
        assert_eq!(mail.client_secret, "legacy-client-secret");
        assert_eq!(mail.refresh_token, "legacy-refresh-token");
        assert_eq!(snap.webhooks[0].secret, "legacy-webhook-secret");

        // Re-saving encrypts secrets at rest on Windows while keeping plaintext in memory.
        loaded.save_webhook(snap.webhooks[0].clone()).unwrap();
        let raw_on_disk = std::fs::read_to_string(&path).unwrap();
        #[cfg(windows)]
        {
            assert!(!raw_on_disk.contains("legacy-telegram-token"));
            assert!(!raw_on_disk.contains("legacy-client-secret"));
            assert!(!raw_on_disk.contains("legacy-refresh-token"));
            assert!(!raw_on_disk.contains("legacy-webhook-secret"));
            assert!(raw_on_disk.contains("dpapi:"));
        }
        #[cfg(not(windows))]
        {
            assert!(raw_on_disk.contains("legacy-webhook-secret"));
        }

        // Reloading from the encrypted file recovers all original secrets transparently.
        let reloaded = GatewayState::load(AppHandle::new_unlocked(), path.clone());
        let snap2 = reloaded.snapshot();
        assert_eq!(snap2.gateways[0].secret, "123456:legacy-telegram-token");
        let mail2 = snap2.gateways[1].email.as_ref().unwrap();
        assert_eq!(mail2.client_secret, "legacy-client-secret");
        assert_eq!(mail2.refresh_token, "legacy-refresh-token");
        assert_eq!(snap2.webhooks[0].secret, "legacy-webhook-secret");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
