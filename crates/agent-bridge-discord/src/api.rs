//! Discord Webhook & Bot REST API client abstraction (`DiscordApi`) with a
//! production `reqwest`-backed [`HttpDiscordApi`] implementation.

use std::fmt;
use std::time::Duration;

use async_trait::async_trait;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Discord snowflake identifier wrapper.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DiscordId(pub String);

impl DiscordId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<String> for DiscordId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for DiscordId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl fmt::Display for DiscordId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Optional file attachment uploaded alongside a Discord message (e.g. `.diff`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscordFileUpload {
    pub filename: String,
    pub bytes: Vec<u8>,
}

/// Abstract Discord egress API (implemented by [`HttpDiscordApi`] in production
/// and an in-memory mock in tests).
#[async_trait]
pub trait DiscordApi: Send + Sync + 'static {
    /// Creates a thread under `parent_channel_id` titled `name`.
    async fn create_thread(
        &self,
        parent_channel_id: &DiscordId,
        name: &str,
    ) -> Result<DiscordId, String>;

    /// Posts a message into `thread_id` via Webhook (`?wait=true&thread_id=...`)
    /// and returns the created Discord message ID.
    async fn webhook_send(
        &self,
        thread_id: &DiscordId,
        content: &str,
        embeds: &[Value],
        attachment: Option<DiscordFileUpload>,
    ) -> Result<DiscordId, String>;

    /// Edits an existing Webhook message inside `thread_id`.
    async fn webhook_edit(
        &self,
        thread_id: &DiscordId,
        message_id: &DiscordId,
        content: &str,
        embeds: &[Value],
    ) -> Result<(), String>;

    /// Posts a Bot REST message (required for interactive Message Component buttons).
    async fn bot_send_message(
        &self,
        thread_id: &DiscordId,
        payload: &Value,
    ) -> Result<DiscordId, String>;

    /// Edits an existing Bot REST message (e.g. disabling approval buttons on resolution).
    async fn bot_edit_message(
        &self,
        thread_id: &DiscordId,
        message_id: &DiscordId,
        payload: &Value,
    ) -> Result<(), String>;

    /// Acknowledges a Discord Gateway interaction (`INTERACTION_CREATE`).
    async fn ack_interaction(
        &self,
        interaction_id: &str,
        interaction_token: &str,
        ephemeral_text: Option<&str>,
    ) -> Result<(), String>;

    /// Downloads a Discord attachment URL (for forwarding user images into `Attachment::Image`).
    async fn download_attachment(&self, url: &str) -> Result<Vec<u8>, String>;
}

/// Production Discord REST + Webhook HTTP client (`reqwest` + `rustls-tls`).
#[derive(Clone)]
pub struct HttpDiscordApi {
    client: Client,
    api_base: String,
    bot_token: String,
    webhook_url: String,
}

impl fmt::Debug for HttpDiscordApi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpDiscordApi")
            .field("api_base", &self.api_base)
            .field("bot_token", &"[REDACTED]")
            .field("webhook_url", &"[REDACTED]")
            .finish()
    }
}

impl HttpDiscordApi {
    pub fn new(
        bot_token: impl Into<String>,
        webhook_url: impl Into<String>,
    ) -> Result<Self, String> {
        let client = Client::builder()
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|e| format!("Failed building Discord HTTP client: {e}"))?;
        Ok(Self {
            client,
            api_base: "https://discord.com/api/v10".into(),
            bot_token: bot_token.into(),
            webhook_url: webhook_url.into().trim_end_matches('/').to_owned(),
        })
    }

    pub fn with_api_base(mut self, api_base: impl Into<String>) -> Self {
        self.api_base = api_base.into().trim_end_matches('/').to_owned();
        self
    }

    fn bot_auth(&self) -> String {
        format!("Bot {}", self.bot_token)
    }
}

#[async_trait]
impl DiscordApi for HttpDiscordApi {
    async fn create_thread(
        &self,
        parent_channel_id: &DiscordId,
        name: &str,
    ) -> Result<DiscordId, String> {
        let url = format!("{}/channels/{}/threads", self.api_base, parent_channel_id);
        let thread_name: String = name.chars().take(100).collect();
        let resp = self
            .client
            .post(&url)
            .header("Authorization", self.bot_auth())
            .json(&json!({
                "name": thread_name,
                "type": 11, // PUBLIC_THREAD
                "auto_archive_duration": 1440
            }))
            .send()
            .await
            .map_err(|e| format!("Discord create_thread failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!(
                "Discord create_thread returned HTTP {}",
                resp.status()
            ));
        }
        let body: Value = resp
            .json()
            .await
            .map_err(|e| format!("Discord create_thread JSON decode failed: {e}"))?;
        body["id"]
            .as_str()
            .map(DiscordId::from)
            .ok_or_else(|| "Discord create_thread response omitted `id`".into())
    }

    async fn webhook_send(
        &self,
        thread_id: &DiscordId,
        content: &str,
        embeds: &[Value],
        attachment: Option<DiscordFileUpload>,
    ) -> Result<DiscordId, String> {
        let url = format!("{}?wait=true&thread_id={}", self.webhook_url, thread_id);
        let payload = json!({ "content": content, "embeds": embeds });
        let resp = if let Some(file) = attachment {
            let form = reqwest::multipart::Form::new()
                .text("payload_json", payload.to_string())
                .part(
                    "files[0]",
                    reqwest::multipart::Part::bytes(file.bytes).file_name(file.filename),
                );
            self.client.post(&url).multipart(form).send().await
        } else {
            self.client.post(&url).json(&payload).send().await
        }
        .map_err(|e| format!("Discord webhook_send failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!(
                "Discord webhook_send returned HTTP {}",
                resp.status()
            ));
        }
        let body: Value = resp
            .json()
            .await
            .map_err(|e| format!("Discord webhook_send JSON decode failed: {e}"))?;
        body["id"]
            .as_str()
            .map(DiscordId::from)
            .ok_or_else(|| "Discord webhook_send omitted `id`".into())
    }

    async fn webhook_edit(
        &self,
        thread_id: &DiscordId,
        message_id: &DiscordId,
        content: &str,
        embeds: &[Value],
    ) -> Result<(), String> {
        let url = format!(
            "{}/messages/{}?thread_id={}",
            self.webhook_url, message_id, thread_id
        );
        let resp = self
            .client
            .patch(&url)
            .json(&json!({ "content": content, "embeds": embeds }))
            .send()
            .await
            .map_err(|e| format!("Discord webhook_edit failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!(
                "Discord webhook_edit returned HTTP {}",
                resp.status()
            ));
        }
        Ok(())
    }

    async fn bot_send_message(
        &self,
        thread_id: &DiscordId,
        payload: &Value,
    ) -> Result<DiscordId, String> {
        let url = format!("{}/channels/{}/messages", self.api_base, thread_id);
        let resp = self
            .client
            .post(&url)
            .header("Authorization", self.bot_auth())
            .json(payload)
            .send()
            .await
            .map_err(|e| format!("Discord bot_send_message failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!(
                "Discord bot_send_message returned HTTP {}",
                resp.status()
            ));
        }
        let body: Value = resp
            .json()
            .await
            .map_err(|e| format!("Discord bot_send_message JSON decode failed: {e}"))?;
        body["id"]
            .as_str()
            .map(DiscordId::from)
            .ok_or_else(|| "Discord bot_send_message omitted `id`".into())
    }

    async fn bot_edit_message(
        &self,
        thread_id: &DiscordId,
        message_id: &DiscordId,
        payload: &Value,
    ) -> Result<(), String> {
        let url = format!(
            "{}/channels/{}/messages/{}",
            self.api_base, thread_id, message_id
        );
        let resp = self
            .client
            .patch(&url)
            .header("Authorization", self.bot_auth())
            .json(payload)
            .send()
            .await
            .map_err(|e| format!("Discord bot_edit_message failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!(
                "Discord bot_edit_message returned HTTP {}",
                resp.status()
            ));
        }
        Ok(())
    }

    async fn ack_interaction(
        &self,
        interaction_id: &str,
        interaction_token: &str,
        ephemeral_text: Option<&str>,
    ) -> Result<(), String> {
        let url = format!(
            "{}/interactions/{}/{}/callback",
            self.api_base, interaction_id, interaction_token
        );
        let body = match ephemeral_text {
            Some(text) => json!({
                "type": 4,
                "data": { "content": text, "flags": 64 }
            }),
            None => json!({ "type": 6 }), // DEFERRED_UPDATE_MESSAGE
        };
        let resp = self
            .client
            .post(&url)
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("Discord ack_interaction failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!(
                "Discord ack_interaction returned HTTP {}",
                resp.status()
            ));
        }
        Ok(())
    }

    async fn download_attachment(&self, url: &str) -> Result<Vec<u8>, String> {
        let resp = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|e| format!("Discord attachment download failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!(
                "Discord attachment download returned HTTP {}",
                resp.status()
            ));
        }
        resp.bytes()
            .await
            .map(|b| b.to_vec())
            .map_err(|e| format!("Discord attachment read failed: {e}"))
    }
}
