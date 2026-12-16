//! Email gateway providers: Gmail (Google API) and Outlook (Microsoft Graph)
//! over OAuth2. The user supplies their own OAuth client (`client_id` /
//! `client_secret` from Google Cloud Console or Azure App Registrations);
//! Velum ships no bundled client credentials. Flow: `authorize_url` is opened
//! in the browser, the provider redirects to `redirect_uri` with `?code=`,
//! the user pastes that code back, `exchange_code` trades it for a refresh
//! token which is stored on the gateway config (same at-rest pattern as the
//! other gateway secrets in `gateways.json`).
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;

pub const DEFAULT_REDIRECT_URI: &str = "http://127.0.0.1:8400/oauth/email";
pub const GMAIL_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
pub const GMAIL_AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
pub const GMAIL_API: &str = "https://gmail.googleapis.com/gmail/v1/users/me";
pub const GRAPH_TOKEN_URL: &str = "https://login.microsoftonline.com/common/oauth2/v2.0/token";
pub const GRAPH_AUTH_URL: &str = "https://login.microsoftonline.com/common/oauth2/v2.0/authorize";
pub const GRAPH_API: &str = "https://graph.microsoft.com/v1.0/me";
pub const GMAIL_SCOPES: &str =
    "https://www.googleapis.com/auth/gmail.modify https://www.googleapis.com/auth/userinfo.email openid";
pub const GRAPH_SCOPES: &str = "offline_access Mail.ReadWrite Mail.Send User.Read";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EmailProvider {
    #[default]
    Gmail,
    Outlook,
}

impl EmailProvider {
    pub fn label(&self) -> &'static str {
        match self {
            EmailProvider::Gmail => "Gmail",
            EmailProvider::Outlook => "Outlook",
        }
    }
    fn token_url(&self) -> &'static str {
        match self {
            EmailProvider::Gmail => GMAIL_TOKEN_URL,
            EmailProvider::Outlook => GRAPH_TOKEN_URL,
        }
    }
    fn scopes(&self) -> &'static str {
        match self {
            EmailProvider::Gmail => GMAIL_SCOPES,
            EmailProvider::Outlook => GRAPH_SCOPES,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EmailConfig {
    pub provider: EmailProvider,
    pub client_id: String,
    pub client_secret: String,
    pub refresh_token: String,
    pub redirect_uri: String,
    /// Connected account address, filled from the provider profile on connect.
    pub account_email: String,
    /// Message IDs already delivered to Team Room / Bot, newest last (dedup).
    pub seen_message_ids: Vec<String>,
}

impl EmailConfig {
    pub fn redirect_uri_or_default(&self) -> &str {
        if self.redirect_uri.trim().is_empty() {
            DEFAULT_REDIRECT_URI
        } else {
            self.redirect_uri.trim()
        }
    }
    pub fn validate_connect(&self) -> Result<(), String> {
        if self.client_id.trim().is_empty() {
            return Err(format!(
                "Add the {} OAuth client_id (your Google Cloud / Azure app).",
                self.provider.label()
            ));
        }
        if self.client_secret.trim().is_empty() {
            return Err(format!(
                "Add the {} OAuth client_secret.",
                self.provider.label()
            ));
        }
        Ok(())
    }
    pub fn validate_connected(&self) -> Result<(), String> {
        self.validate_connect()?;
        if self.refresh_token.trim().is_empty() {
            return Err(format!(
                "This {} gateway is not connected yet. Open the auth URL, then paste the code to connect.",
                self.provider.label()
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct EmailMessage {
    pub id: String,
    pub thread_id: String,
    pub from: String,
    pub to: String,
    pub subject: String,
    pub snippet: String,
    pub body_text: String,
    pub date: String,
    pub unread: bool,
}

#[derive(Clone, Debug)]
pub struct TokenSet {
    pub access_token: String,
    pub refresh_token: Option<String>,
}

/// Build the provider consent URL. Register `redirect_uri` verbatim in the
/// OAuth client first (Google Cloud Console / Azure redirect URIs).
pub fn authorize_url(cfg: &EmailConfig, state: &str) -> Result<String, String> {
    cfg.validate_connect()?;
    let base = match cfg.provider {
        EmailProvider::Gmail => GMAIL_AUTH_URL,
        EmailProvider::Outlook => GRAPH_AUTH_URL,
    };
    let mut url = url::Url::parse(base).map_err(|e| e.to_string())?;
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("client_id", cfg.client_id.trim());
        q.append_pair("redirect_uri", cfg.redirect_uri_or_default());
        q.append_pair("response_type", "code");
        q.append_pair("scope", cfg.provider.scopes());
        q.append_pair("state", state);
        if cfg.provider == EmailProvider::Gmail {
            q.append_pair("access_type", "offline");
            q.append_pair("prompt", "consent");
        }
    }
    Ok(url.to_string())
}

fn http_client() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(25))
        .build()
        .map_err(|e| e.to_string())
}

fn token_request(cfg: &EmailConfig, params: &[(&str, &str)]) -> Result<TokenSet, String> {
    let client = http_client()?;
    let resp = client
        .post(cfg.provider.token_url())
        .form(params)
        .send()
        .map_err(|e| format!("{} token request failed: {e}", cfg.provider.label()))?;
    let status = resp.status();
    let body = resp.text().map_err(|e| e.to_string())?;
    let val: Value = serde_json::from_str(&body).map_err(|_| {
        format!(
            "{} token endpoint returned HTTP {status}.",
            cfg.provider.label()
        )
    })?;
    if !status.is_success() {
        let detail = val["error_description"]
            .as_str()
            .or_else(|| val["error"].as_str())
            .unwrap_or("unknown error");
        return Err(format!(
            "{} OAuth failed (HTTP {status}): {detail}",
            cfg.provider.label()
        ));
    }
    let access_token = val["access_token"]
        .as_str()
        .ok_or("Token response had no access_token.")?
        .to_string();
    Ok(TokenSet {
        access_token,
        refresh_token: val["refresh_token"].as_str().map(str::to_string),
    })
}

/// Trade the pasted `?code=` value for tokens. Google/Microsoft may only
/// return a refresh token on first consent, hence `prompt=consent` above.
pub fn exchange_code(cfg: &EmailConfig, code: &str) -> Result<TokenSet, String> {
    cfg.validate_connect()?;
    let code = extract_code(code);
    if code.is_empty() {
        return Err(
            "Paste the authorization code (or the full redirect URL containing ?code=).".into(),
        );
    }
    let redirect = cfg.redirect_uri_or_default().to_string();
    let mut params: Vec<(&str, &str)> = vec![
        ("client_id", cfg.client_id.trim()),
        ("client_secret", cfg.client_secret.trim()),
        ("code", &code),
        ("redirect_uri", &redirect),
        ("grant_type", "authorization_code"),
    ];
    let scopes = cfg.provider.scopes().to_string();
    if cfg.provider == EmailProvider::Outlook {
        params.push(("scope", &scopes));
    }
    token_request(cfg, &params)
}

pub fn refresh_access_token(cfg: &EmailConfig) -> Result<String, String> {
    cfg.validate_connected()?;
    let mut params: Vec<(&str, &str)> = vec![
        ("client_id", cfg.client_id.trim()),
        ("client_secret", cfg.client_secret.trim()),
        ("refresh_token", cfg.refresh_token.trim()),
        ("grant_type", "refresh_token"),
    ];
    let scopes = cfg.provider.scopes().to_string();
    if cfg.provider == EmailProvider::Outlook {
        params.push(("scope", &scopes));
    }
    Ok(token_request(cfg, &params)?.access_token)
}

/// Accept either a bare code or the full redirected URL the user copied.
pub fn extract_code(input: &str) -> String {
    let input = input.trim();
    if let Ok(url) = url::Url::parse(input) {
        if let Some((_, code)) = url.query_pairs().find(|(k, _)| k == "code") {
            return code.into_owned();
        }
    }
    input
        .trim_start_matches("code=")
        .split('&')
        .next()
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn get_json(cfg: &EmailConfig, token: &str, url: &str) -> Result<Value, String> {
    let resp = http_client()?
        .get(url)
        .bearer_auth(token)
        .send()
        .map_err(|e| format!("{} request failed: {e}", cfg.provider.label()))?;
    let status = resp.status();
    let body = resp.text().map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!(
            "{} HTTP {status}: {}",
            cfg.provider.label(),
            body.chars().take(300).collect::<String>()
        ));
    }
    serde_json::from_str(&body).map_err(|e| e.to_string())
}

fn post_json(cfg: &EmailConfig, token: &str, url: &str, payload: &Value) -> Result<Value, String> {
    let resp = http_client()?
        .post(url)
        .bearer_auth(token)
        .header("Content-Type", "application/json")
        .body(payload.to_string())
        .send()
        .map_err(|e| format!("{} send failed: {e}", cfg.provider.label()))?;
    let status = resp.status();
    let body = resp.text().map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!(
            "{} HTTP {status}: {}",
            cfg.provider.label(),
            body.chars().take(300).collect::<String>()
        ));
    }
    if body.trim().is_empty() {
        return Ok(json!({ "ok": true }));
    }
    serde_json::from_str(&body).map_err(|e| e.to_string())
}

/// Connected account address (`users/me/profile` or Graph `/me`).
pub fn fetch_account_email(cfg: &EmailConfig, token: &str) -> Result<String, String> {
    match cfg.provider {
        EmailProvider::Gmail => {
            let val = get_json(cfg, token, &format!("{GMAIL_API}/profile"))?;
            Ok(val["emailAddress"].as_str().unwrap_or_default().to_string())
        }
        EmailProvider::Outlook => {
            let val = get_json(cfg, token, GRAPH_API)?;
            Ok(val["mail"]
                .as_str()
                .or_else(|| val["userPrincipalName"].as_str())
                .unwrap_or_default()
                .to_string())
        }
    }
}

/// List inbox messages (newest first). `query` is a Gmail search string for
/// Gmail and is ignored for Outlook (Graph inbox, unread first not forced).
pub fn list_messages(
    cfg: &EmailConfig,
    query: &str,
    limit: usize,
) -> Result<Vec<EmailMessage>, String> {
    let token = refresh_access_token(cfg)?;
    let limit = limit.clamp(1, 50);
    match cfg.provider {
        EmailProvider::Gmail => {
            let mut url =
                url::Url::parse(&format!("{GMAIL_API}/messages")).map_err(|e| e.to_string())?;
            {
                let mut q = url.query_pairs_mut();
                q.append_pair("maxResults", &limit.to_string());
                let query = if query.trim().is_empty() {
                    "in:inbox"
                } else {
                    query.trim()
                };
                q.append_pair("q", query);
            }
            let list = get_json(cfg, &token, url.as_str())?;
            let mut out = Vec::new();
            if let Some(items) = list["messages"].as_array() {
                for item in items.iter().take(limit) {
                    if let Some(id) = item["id"].as_str() {
                        out.push(get_message_with_token(cfg, &token, id)?);
                    }
                }
            }
            Ok(out)
        }
        EmailProvider::Outlook => {
            let mut url = url::Url::parse(&format!("{GRAPH_API}/mailFolders/inbox/messages"))
                .map_err(|e| e.to_string())?;
            {
                let mut q = url.query_pairs_mut();
                q.append_pair("$top", &limit.to_string());
                q.append_pair("$orderby", "receivedDateTime desc");
                q.append_pair("$select", "id,subject,sender,toRecipients,bodyPreview,body,receivedDateTime,isRead,conversationId");
            }
            let val = get_json(cfg, &token, url.as_str())?;
            Ok(val["value"]
                .as_array()
                .map(|arr| arr.iter().map(normalize_graph).collect())
                .unwrap_or_default())
        }
    }
}

pub fn get_message(cfg: &EmailConfig, id: &str) -> Result<EmailMessage, String> {
    let token = refresh_access_token(cfg)?;
    get_message_with_token(cfg, &token, id)
}

fn get_message_with_token(
    cfg: &EmailConfig,
    token: &str,
    id: &str,
) -> Result<EmailMessage, String> {
    match cfg.provider {
        EmailProvider::Gmail => {
            let val = get_json(cfg, token, &format!("{GMAIL_API}/messages/{id}"))?;
            Ok(normalize_gmail(&val))
        }
        EmailProvider::Outlook => {
            let val = get_json(cfg, token, &format!("{GRAPH_API}/messages/{id}"))?;
            Ok(normalize_graph(&val))
        }
    }
}

/// Send a plain-text message. Returns the provider message id when given.
pub fn send_message(
    cfg: &EmailConfig,
    to: &str,
    subject: &str,
    body: &str,
) -> Result<String, String> {
    if to.trim().is_empty() || !to.contains('@') {
        return Err("Provide a valid recipient email address.".into());
    }
    if subject.trim().is_empty() {
        return Err("Provide a subject.".into());
    }
    let token = refresh_access_token(cfg)?;
    match cfg.provider {
        EmailProvider::Gmail => {
            let from = if cfg.account_email.trim().is_empty() {
                "me"
            } else {
                cfg.account_email.trim()
            };
            let raw =
                base64_url_encode(build_rfc822(from, to.trim(), subject.trim(), body).as_bytes());
            let val = post_json(
                cfg,
                &token,
                &format!("{GMAIL_API}/messages/send"),
                &json!({ "raw": raw }),
            )?;
            Ok(val["id"].as_str().unwrap_or_default().to_string())
        }
        EmailProvider::Outlook => {
            let recipients: Vec<Value> = to
                .split([';', ','])
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|addr| json!({ "emailAddress": { "address": addr } }))
                .collect();
            let payload = json!({
                "message": {
                    "subject": subject.trim(),
                    "body": { "contentType": "Text", "content": body },
                    "toRecipients": recipients
                },
                "saveToSentItems": true
            });
            let val = post_json(cfg, &token, &format!("{GRAPH_API}/sendMail"), &payload)?;
            Ok(val["id"].as_str().unwrap_or_default().to_string())
        }
    }
}

pub fn build_rfc822(from: &str, to: &str, subject: &str, body: &str) -> String {
    format!(
        "From: {from}\r\nTo: {to}\r\nSubject: {subject}\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=\"UTF-8\"\r\n\r\n{body}"
    )
}

fn header_value(headers: &Value, name: &str) -> String {
    headers
        .as_array()
        .and_then(|arr| {
            arr.iter().find(|h| {
                h["name"]
                    .as_str()
                    .is_some_and(|n| n.eq_ignore_ascii_case(name))
            })
        })
        .and_then(|h| h["value"].as_str())
        .unwrap_or_default()
        .to_string()
}

fn gmail_body(payload: &Value) -> String {
    if let Some(data) = payload["body"]["data"].as_str() {
        if let Some(text) = base64_url_decode(data) {
            return text;
        }
    }
    if let Some(parts) = payload["parts"].as_array() {
        for part in parts {
            if part["mimeType"].as_str() == Some("text/plain") {
                let text = gmail_body(part);
                if !text.is_empty() {
                    return text;
                }
            }
        }
        for part in parts {
            let text = gmail_body(part);
            if !text.is_empty() {
                return text;
            }
        }
    }
    String::new()
}

pub fn normalize_gmail(val: &Value) -> EmailMessage {
    let payload = &val["payload"];
    let headers = &payload["headers"];
    let labels = val["labelIds"].as_array();
    let unread = labels.is_some_and(|l| l.iter().any(|x| x.as_str() == Some("UNREAD")));
    let snippet = val["snippet"].as_str().unwrap_or_default().to_string();
    let mut body = gmail_body(payload);
    if body.trim().is_empty() {
        body = snippet.clone();
    }
    EmailMessage {
        id: val["id"].as_str().unwrap_or_default().to_string(),
        thread_id: val["threadId"].as_str().unwrap_or_default().to_string(),
        from: header_value(headers, "From"),
        to: header_value(headers, "To"),
        subject: header_value(headers, "Subject"),
        snippet,
        body_text: body,
        date: header_value(headers, "Date"),
        unread,
    }
}

pub fn normalize_graph(val: &Value) -> EmailMessage {
    let sender = &val["sender"]["emailAddress"];
    let from = match (sender["name"].as_str(), sender["address"].as_str()) {
        (Some(n), Some(a)) if !n.is_empty() => format!("{n} <{a}>"),
        (_, Some(a)) => a.to_string(),
        _ => String::new(),
    };
    let to = val["toRecipients"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|r| r["emailAddress"]["address"].as_str())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    let body = if val["body"]["contentType"].as_str() == Some("text") {
        val["body"]["content"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    } else {
        val["bodyPreview"].as_str().unwrap_or_default().to_string()
    };
    EmailMessage {
        id: val["id"].as_str().unwrap_or_default().to_string(),
        thread_id: val["conversationId"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        from,
        to,
        subject: val["subject"].as_str().unwrap_or_default().to_string(),
        snippet: val["bodyPreview"].as_str().unwrap_or_default().to_string(),
        body_text: body,
        date: val["receivedDateTime"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        unread: !val["isRead"].as_bool().unwrap_or(false),
    }
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64_url_encode(bytes: &[u8]) -> String {
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(B64[(n >> 6) as usize & 63] as char);
        }
        if chunk.len() > 2 {
            out.push(B64[n as usize & 63] as char);
        }
    }
    out.replace('+', "-").replace('/', "_")
}

pub fn base64_url_decode(input: &str) -> Option<String> {
    let clean: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace() && *b != b'=')
        .map(|b| match b {
            b'-' => b'+',
            b'_' => b'/',
            other => other,
        })
        .collect();
    let mut vals = Vec::with_capacity(clean.len());
    for b in &clean {
        vals.push(B64.iter().position(|c| c == b)? as u8);
    }
    let mut bytes = Vec::new();
    for chunk in vals.chunks(4) {
        if chunk.len() == 1 {
            return None;
        }
        let n = chunk.iter().fold(0u32, |acc, v| (acc << 6) | *v as u32) << (6 * (4 - chunk.len()));
        bytes.push((n >> 16) as u8);
        if chunk.len() > 2 {
            bytes.push((n >> 8) as u8);
        }
        if chunk.len() > 3 {
            bytes.push(n as u8);
        }
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(provider: EmailProvider) -> EmailConfig {
        EmailConfig {
            provider,
            client_id: "cid".into(),
            client_secret: "sec".into(),
            ..Default::default()
        }
    }

    #[test]
    fn authorize_urls_request_offline_refresh_tokens() {
        let g = authorize_url(&cfg(EmailProvider::Gmail), "st").unwrap();
        assert!(g.starts_with(GMAIL_AUTH_URL));
        assert!(g.contains("client_id=cid"));
        assert!(g.contains("access_type=offline"));
        assert!(g.contains("gmail.modify"));
        let o = authorize_url(&cfg(EmailProvider::Outlook), "st").unwrap();
        assert!(o.starts_with(GRAPH_AUTH_URL));
        assert!(o.contains("offline_access"));
        assert!(o.contains("Mail.Send"));
    }

    #[test]
    fn extract_code_accepts_bare_code_and_redirect_url() {
        assert_eq!(extract_code("abc123"), "abc123");
        assert_eq!(
            extract_code("http://127.0.0.1:8400/oauth/email?code=xyz&state=s"),
            "xyz"
        );
    }

    #[test]
    fn base64url_round_trips_and_rfc822_is_well_formed() {
        for text in ["", "f", "fo", "foo", "Hello, Velum!", "üñïçødé ✉"] {
            assert_eq!(
                base64_url_decode(&base64_url_encode(text.as_bytes())).unwrap(),
                text
            );
        }
        assert_eq!(base64_url_encode(b"Hello"), "SGVsbG8");
        let raw = build_rfc822("a@x.io", "b@y.io", "Hi", "Body");
        assert!(raw.starts_with("From: a@x.io\r\nTo: b@y.io\r\nSubject: Hi\r\n"));
        assert!(raw.ends_with("\r\n\r\nBody"));
    }

    #[test]
    fn normalizes_gmail_and_graph_messages() {
        let gmail = json!({
            "id": "m1", "threadId": "t1", "snippet": "snip", "labelIds": ["UNREAD"],
            "payload": { "headers": [
                {"name": "From", "value": "A <a@x.io>"},
                {"name": "Subject", "value": "Hello"},
                {"name": "Date", "value": "Mon, 1 Jan 2026"}
            ], "parts": [
                {"mimeType": "text/plain", "body": {"data": base64_url_encode(b"Plain body")}}
            ]}
        });
        let m = normalize_gmail(&gmail);
        assert_eq!(m.subject, "Hello");
        assert_eq!(m.body_text, "Plain body");
        assert!(m.unread);

        let graph = json!({
            "id": "g1", "conversationId": "c1", "subject": "Yo", "isRead": false,
            "receivedDateTime": "2026-01-01T00:00:00Z", "bodyPreview": "prev",
            "sender": {"emailAddress": {"name": "B", "address": "b@y.io"}},
            "toRecipients": [{"emailAddress": {"address": "a@x.io"}}],
            "body": {"contentType": "text", "content": "Full text"}
        });
        let m = normalize_graph(&graph);
        assert_eq!(m.from, "B <b@y.io>");
        assert_eq!(m.to, "a@x.io");
        assert_eq!(m.body_text, "Full text");
        assert!(m.unread);
    }

    #[test]
    fn send_rejects_bad_recipient_and_empty_subject_before_network() {
        let c = cfg(EmailProvider::Gmail);
        assert!(send_message(&c, "not-an-email", "Hi", "x")
            .unwrap_err()
            .contains("valid recipient"));
        assert!(send_message(&c, "b@y.io", "  ", "x")
            .unwrap_err()
            .contains("subject"));
        assert!(exchange_code(&c, "")
            .unwrap_err()
            .contains("authorization code"));
    }

    #[test]
    fn validation_and_legacy_serde_defaults() {
        assert!(cfg(EmailProvider::Gmail).validate_connected().is_err());
        let legacy: EmailConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy.provider, EmailProvider::Gmail);
        assert_eq!(legacy.redirect_uri_or_default(), DEFAULT_REDIRECT_URI);
    }
}
