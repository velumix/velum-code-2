//! Email gateway providers: Gmail (Google API) and Outlook (Microsoft Graph)
//! over OAuth2. Supports optional build-time bundled desktop OAuth client
//! registrations (`EmailConfig::bundled`) as well as user-supplied client
//! credentials (`client_id` / `client_secret` from Google Cloud Console or
//! Azure App Registrations). Browser sign-in uses a local callback listener
//! with per-attempt state and PKCE, then stores the refresh token on the
//! gateway config in `gateways.json` (DPAPI-encrypted at rest on Windows).
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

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
    /// Publisher registration compiled into the desktop release. Client IDs
    /// and Google's installed-app client value are public in distributed apps.
    /// Never supply a web/confidential-client secret here.
    pub fn bundled(provider: EmailProvider) -> Option<Self> {
        let (id, desktop_value) = match provider {
            EmailProvider::Gmail => (
                option_env!("VELUM_GOOGLE_DESKTOP_CLIENT_ID").unwrap_or(""),
                option_env!("VELUM_GOOGLE_DESKTOP_CLIENT_SECRET").unwrap_or(""),
            ),
            EmailProvider::Outlook => (
                option_env!("VELUM_MICROSOFT_DESKTOP_CLIENT_ID").unwrap_or(""),
                "",
            ),
        };
        Self::from_registration(provider, id, desktop_value)
    }

    fn from_registration(provider: EmailProvider, id: &str, desktop_value: &str) -> Option<Self> {
        let id = id.trim();
        if id.is_empty() {
            return None;
        }
        Some(Self {
            provider,
            client_id: id.into(),
            client_secret: if provider == EmailProvider::Gmail {
                desktop_value.trim().into()
            } else {
                String::new()
            },
            ..Default::default()
        })
    }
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
        Ok(())
    }
    pub fn validate_connected(&self) -> Result<(), String> {
        self.validate_connect()?;
        if self.refresh_token.trim().is_empty() {
            return Err(format!(
                "This {} gateway is not connected yet. Click Sign in and finish connecting in your browser.",
                self.provider.label()
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EmailFolder {
    #[default]
    Inbox,
    Unread,
    Starred,
    Sent,
    Drafts,
    Archive,
    Trash,
    All,
}

impl EmailFolder {
    pub const ALL_FOLDERS: [Self; 8] = [
        Self::Inbox,
        Self::Unread,
        Self::Starred,
        Self::Sent,
        Self::Drafts,
        Self::Archive,
        Self::Trash,
        Self::All,
    ];

    pub fn parse_opt(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" => None,
            "inbox" => Some(Self::Inbox),
            "unread" => Some(Self::Unread),
            "starred" | "flagged" => Some(Self::Starred),
            "sent" => Some(Self::Sent),
            "drafts" | "draft" => Some(Self::Drafts),
            "archive" | "archived" => Some(Self::Archive),
            "trash" | "deleted" => Some(Self::Trash),
            "all" | "all_mail" | "allmail" => Some(Self::All),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inbox => "inbox",
            Self::Unread => "unread",
            Self::Starred => "starred",
            Self::Sent => "sent",
            Self::Drafts => "drafts",
            Self::Archive => "archive",
            Self::Trash => "trash",
            Self::All => "all",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Inbox => "Inbox",
            Self::Unread => "Unread",
            Self::Starred => "Starred",
            Self::Sent => "Sent",
            Self::Drafts => "Drafts",
            Self::Archive => "Archive",
            Self::Trash => "Trash",
            Self::All => "All Mail",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmailAction {
    MarkRead,
    MarkUnread,
    Star,
    Unstar,
    Archive,
    Trash,
}

impl EmailAction {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "mark_read" | "read" => Ok(Self::MarkRead),
            "mark_unread" | "unread" => Ok(Self::MarkUnread),
            "star" | "flag" => Ok(Self::Star),
            "unstar" | "unflag" => Ok(Self::Unstar),
            "archive" => Ok(Self::Archive),
            "trash" | "delete" => Ok(Self::Trash),
            other => Err(format!(
                "Unknown email action '{other}'. Use mark_read, mark_unread, star, unstar, archive, or trash."
            )),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EmailAttachmentMeta {
    pub filename: String,
    pub mime_type: String,
    pub size: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EmailMessage {
    pub id: String,
    pub thread_id: String,
    pub from: String,
    pub to: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cc: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub reply_to: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub message_id_header: String,
    pub subject: String,
    pub snippet: String,
    pub body_text: String,
    pub date: String,
    pub unread: bool,
    pub starred: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<EmailAttachmentMeta>,
    #[serde(skip_serializing_if = "is_false")]
    pub body_truncated: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EmailSummary {
    pub id: String,
    pub thread_id: String,
    pub from: String,
    pub to: String,
    pub subject: String,
    pub snippet: String,
    pub date: String,
    pub unread: bool,
    pub starred: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub has_attachments: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body_text: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EmailListPage {
    pub gateway_id: String,
    pub account_email: String,
    pub provider: EmailProvider,
    pub folder: String,
    pub query: String,
    pub messages: Vec<EmailSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_page_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result_size_estimate: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SendEmailOptions {
    pub to: String,
    pub cc: String,
    pub subject: String,
    pub body: String,
    pub reply_to_message_id: Option<String>,
    pub thread_id: Option<String>,
}

fn is_false(v: &bool) -> bool {
    !*v
}

pub const DEFAULT_MAX_BODY_CHARS: usize = 16_000;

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

/// Owns the listener before the browser opens; dropping it releases the port.
pub struct EmailSignIn {
    listener: TcpListener,
    pub url: String,
    cfg: EmailConfig,
    state: String,
    verifier: String,
    cancel: Arc<AtomicBool>,
}

impl EmailSignIn {
    pub fn start(cfg: &EmailConfig, cancel: Arc<AtomicBool>) -> Result<Self, String> {
        cfg.validate_connect()?;
        let redirect = url::Url::parse(cfg.redirect_uri_or_default()).map_err(|e| e.to_string())?;
        if redirect.scheme() != "http"
            || redirect.host_str() != Some("127.0.0.1")
            || !redirect.username().is_empty()
            || redirect.password().is_some()
            || redirect.query().is_some()
            || redirect.fragment().is_some()
        {
            return Err("Email sign-in requires an http://127.0.0.1 loopback redirect URI.".into());
        }
        let listener = TcpListener::bind(("127.0.0.1", redirect.port_or_known_default().unwrap_or(8400)))
            .map_err(|e| format!("Cannot start email sign-in callback: {e}. Close another sign-in attempt and retry."))?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let state = random_secret()?;
        let verifier = random_secret()?;
        let mut url = url::Url::parse(&authorize_url(cfg, &state)?).map_err(|e| e.to_string())?;
        url.query_pairs_mut()
            .append_pair(
                "code_challenge",
                &base64_url_encode(&Sha256::digest(verifier.as_bytes())),
            )
            .append_pair("code_challenge_method", "S256");
        Ok(Self {
            listener,
            url: url.to_string(),
            cfg: cfg.clone(),
            state,
            verifier,
            cancel,
        })
    }

    pub fn wait(self) -> Result<TokenSet, String> {
        let code = self.wait_code(Duration::from_secs(300))?;
        if self.cancel.load(Ordering::Relaxed) {
            return Err("Email sign-in cancelled.".into());
        }
        exchange_code_pkce(&self.cfg, &code, Some(&self.verifier))
    }

    fn wait_code(&self, timeout: Duration) -> Result<String, String> {
        let deadline = Instant::now() + timeout;
        let path = url::Url::parse(self.cfg.redirect_uri_or_default())
            .unwrap()
            .path()
            .to_string();
        while Instant::now() < deadline {
            if self.cancel.load(Ordering::Relaxed) {
                return Err("Email sign-in cancelled.".into());
            }
            let (mut stream, _) = match self.listener.accept() {
                Ok(pair) => pair,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }
                Err(e) => return Err(format!("Email callback failed: {e}")),
            };
            // On Windows (Winsock2), accepted sockets inherit non-blocking mode
            // from the listening socket. Switch back to blocking mode before
            // applying read/write timeouts so delayed or chunked browser
            // requests do not fail immediately with WouldBlock.
            let _ = stream.set_nonblocking(false);
            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
            let mut request = Vec::new();
            let request_deadline = Instant::now() + Duration::from_secs(3);
            let mut buf = [0u8; 1024];
            while request.len() < 16384
                && !request.windows(4).any(|w| w == b"\r\n\r\n")
                && Instant::now() < request_deadline
                && !self.cancel.load(Ordering::Relaxed)
            {
                match stream.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => request.extend_from_slice(&buf[..n]),
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) =>
                    {
                        if !request.is_empty() && request.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                        continue;
                    }
                    Err(_) => break,
                }
            }
            if request.is_empty() {
                // Browsers often open speculative preconnect sockets and close
                // them without sending HTTP bytes; ignore silently.
                continue;
            }
            let request = String::from_utf8_lossy(&request);
            let mut parts = request
                .lines()
                .next()
                .unwrap_or_default()
                .split_whitespace();
            if parts.next() != Some("GET") {
                respond(&mut stream, "400 Bad Request", "Invalid callback.");
                continue;
            }
            let target = parts.next().unwrap_or_default();
            let Ok(url) = url::Url::parse(&format!("http://127.0.0.1{target}")) else {
                continue;
            };
            if url.path() == "/favicon.ico" {
                respond(&mut stream, "404 Not Found", "Not found.");
                continue;
            }
            let pairs: Vec<_> = url.query_pairs().collect();
            let states: Vec<_> = pairs.iter().filter(|(k, _)| k == "state").collect();
            if url.path() != path || states.len() != 1 || states[0].1 != self.state {
                respond(
                    &mut stream,
                    "400 Bad Request",
                    "This callback does not match the active sign-in. Return to your sign-in tab.",
                );
                continue;
            }
            if pairs.iter().any(|(k, _)| k == "error") {
                respond(
                    &mut stream,
                    "200 OK",
                    "Sign-in was declined. You can close this tab and retry in Velum.",
                );
                return Err(
                    "Email sign-in was declined or cancelled by the provider. Please retry.".into(),
                );
            }
            let codes: Vec<_> = pairs.iter().filter(|(k, _)| k == "code").collect();
            if codes.len() != 1 || codes[0].1.is_empty() {
                respond(
                    &mut stream,
                    "400 Bad Request",
                    "Missing authorization code.",
                );
                continue;
            }
            respond(&mut stream, "200 OK", "Authorization received. You can close this tab. Velum is finishing your email connection.");
            return Ok(codes[0].1.to_string());
        }
        Err("Email sign-in timed out. Click Sign in to try again.".into())
    }
}

fn random_secret() -> Result<String, String> {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut bytes = [0u8; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| "Could not generate OAuth security values.".to_string())?;
    Ok(base64_url_encode(&bytes))
}

fn respond(stream: &mut TcpStream, status: &str, body: &str) {
    let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}", body.len());
    let _ = stream.flush();
    let _ = stream.shutdown(std::net::Shutdown::Write);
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
    exchange_code_pkce(cfg, code, None)
}

fn exchange_code_pkce(
    cfg: &EmailConfig,
    code: &str,
    verifier: Option<&str>,
) -> Result<TokenSet, String> {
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
    if let Some(verifier) = verifier {
        params.push(("code_verifier", verifier));
    }
    params.retain(|(key, value)| *key != "client_secret" || !value.is_empty());
    token_request(cfg, &params)
}

/// Exchange the stored refresh token for a fresh access token, returning the
/// full `TokenSet` so callers can persist any rotated `refresh_token` returned
/// by the OAuth provider (e.g. Microsoft identity platform).
pub fn refresh_token_set(cfg: &EmailConfig) -> Result<TokenSet, String> {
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
    params.retain(|(key, value)| *key != "client_secret" || !value.is_empty());
    token_request(cfg, &params)
}

#[allow(dead_code)]
pub fn refresh_access_token(cfg: &EmailConfig) -> Result<String, String> {
    Ok(refresh_token_set(cfg)?.access_token)
}

fn apply_rotated_refresh_token(cfg: &mut EmailConfig, tokens: &TokenSet) -> bool {
    if let Some(rotated) = tokens
        .refresh_token
        .as_deref()
        .map(str::trim)
        .filter(|rt| !rt.is_empty() && *rt != cfg.refresh_token.trim())
    {
        cfg.refresh_token = rotated.to_string();
        true
    } else {
        false
    }
}

fn refresh_access_token_rotating(cfg: &mut EmailConfig) -> Result<String, String> {
    let tokens = refresh_token_set(cfg)?;
    let _ = apply_rotated_refresh_token(cfg, &tokens);
    Ok(tokens.access_token)
}

fn is_invalid_segment_char(c: char) -> bool {
    matches!(c, '/' | '\\' | '?' | '#') || c.is_whitespace() || c.is_control()
}

/// Validate and percent-encode a single REST API path segment (`message_id` or
/// `thread_id`) so untrusted IDs cannot perform path traversal or inject query
/// strings / fragments.
pub fn encode_api_segment(id: &str) -> Result<String, String> {
    if id.is_empty() || id == "." || id.contains("..") {
        return Err("Invalid email identifier.".into());
    }
    if id.chars().any(is_invalid_segment_char) {
        return Err("Invalid email identifier.".into());
    }
    let mut out = String::with_capacity(id.len());
    for byte in id.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(*byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    Ok(out)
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

fn get_json_with(
    client: &reqwest::blocking::Client,
    cfg: &EmailConfig,
    token: &str,
    url: &str,
) -> Result<Value, String> {
    let mut last_err = String::new();
    for attempt in 0..3u64 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(200 * attempt));
        }
        let resp = match client.get(url).bearer_auth(token).send() {
            Ok(r) => r,
            Err(e) => {
                last_err = format!("{} request failed: {e}", cfg.provider.label());
                continue;
            }
        };
        let status = resp.status();
        let body = match resp.text() {
            Ok(t) => t,
            Err(e) => {
                last_err = e.to_string();
                continue;
            }
        };
        if matches!(status.as_u16(), 429 | 502 | 503 | 504) && attempt < 2 {
            last_err = format!(
                "{} HTTP {status}: {}",
                cfg.provider.label(),
                body.chars().take(300).collect::<String>()
            );
            continue;
        }
        if !status.is_success() {
            return Err(format!(
                "{} HTTP {status}: {}",
                cfg.provider.label(),
                body.chars().take(300).collect::<String>()
            ));
        }
        return serde_json::from_str(&body).map_err(|e| e.to_string());
    }
    Err(last_err)
}

fn get_json(cfg: &EmailConfig, token: &str, url: &str) -> Result<Value, String> {
    get_json_with(&http_client()?, cfg, token, url)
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

fn patch_json(cfg: &EmailConfig, token: &str, url: &str, payload: &Value) -> Result<Value, String> {
    let resp = http_client()?
        .patch(url)
        .bearer_auth(token)
        .header("Content-Type", "application/json")
        .body(payload.to_string())
        .send()
        .map_err(|e| format!("{} update failed: {e}", cfg.provider.label()))?;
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

/// Compose the Gmail `q` parameter from an optional folder and search query.
pub fn compose_gmail_query(folder: Option<EmailFolder>, query: &str) -> String {
    let q = query.trim();
    let folder_expr = match folder {
        Some(EmailFolder::Inbox) => Some("in:inbox"),
        Some(EmailFolder::Unread) => Some("in:inbox is:unread"),
        Some(EmailFolder::Starred) => Some("is:starred"),
        Some(EmailFolder::Sent) => Some("in:sent"),
        Some(EmailFolder::Drafts) => Some("in:drafts"),
        Some(EmailFolder::Archive) => Some("-in:inbox -in:trash -in:spam"),
        Some(EmailFolder::Trash) => Some("in:trash"),
        Some(EmailFolder::All) => None,
        None => {
            if q.is_empty() {
                Some("in:inbox")
            } else {
                None
            }
        }
    };
    match (folder_expr, q.is_empty()) {
        (Some(f), true) => f.to_string(),
        (Some(f), false) => format!("{f} ({q})"),
        (None, true) => String::new(),
        (None, false) => q.to_string(),
    }
}

/// Fast, paginated message listing for browsing folders and search results.
/// When `include_body` is false (default for browsing), Gmail uses
/// `format=metadata` with concurrent header fetches so 20 messages load in a
/// fraction of a second with compact output.
#[allow(dead_code)]
pub fn list_messages_page(
    cfg: &EmailConfig,
    folder: Option<EmailFolder>,
    query: &str,
    limit: usize,
    page_token: Option<&str>,
    include_body: bool,
) -> Result<EmailListPage, String> {
    let mut cfg_copy = cfg.clone();
    list_messages_page_mut(
        &mut cfg_copy,
        folder,
        query,
        limit,
        page_token,
        include_body,
    )
}

pub(crate) fn list_messages_page_mut(
    cfg: &mut EmailConfig,
    folder: Option<EmailFolder>,
    query: &str,
    limit: usize,
    page_token: Option<&str>,
    include_body: bool,
) -> Result<EmailListPage, String> {
    let token = refresh_access_token_rotating(cfg)?;
    let client = http_client()?;
    let limit = limit.clamp(1, 50);
    let effective_folder = folder.map(|f| f.as_str().to_string()).unwrap_or_else(|| {
        if query.trim().is_empty() {
            "inbox".to_string()
        } else {
            "all".to_string()
        }
    });

    match cfg.provider {
        EmailProvider::Gmail => {
            let mut url =
                url::Url::parse(&format!("{GMAIL_API}/messages")).map_err(|e| e.to_string())?;
            let composed = compose_gmail_query(folder, query);
            {
                let mut q = url.query_pairs_mut();
                q.append_pair("maxResults", &limit.to_string());
                if !composed.is_empty() {
                    q.append_pair("q", &composed);
                }
                if matches!(folder, Some(EmailFolder::Trash | EmailFolder::All)) {
                    q.append_pair("includeSpamTrash", "true");
                }
                if let Some(pt) = page_token.map(str::trim).filter(|s| !s.is_empty()) {
                    q.append_pair("pageToken", pt);
                }
            }
            let list = get_json_with(&client, cfg, &token, url.as_str())?;
            let ids: Vec<String> = list["messages"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .take(limit)
                        .filter_map(|item| item["id"].as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();

            let messages =
                fetch_gmail_summaries_parallel(&client, cfg, &token, &ids, include_body)?;
            let next_page_token = list["nextPageToken"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let result_size_estimate = list["resultSizeEstimate"].as_u64();

            Ok(EmailListPage {
                gateway_id: String::new(),
                account_email: cfg.account_email.clone(),
                provider: cfg.provider,
                folder: effective_folder,
                query: query.trim().to_string(),
                messages,
                next_page_token,
                result_size_estimate,
            })
        }
        EmailProvider::Outlook => {
            let folder_path = match folder {
                Some(EmailFolder::Inbox) | Some(EmailFolder::Unread) | None
                    if query.trim().is_empty() =>
                {
                    format!("{GRAPH_API}/mailFolders/inbox/messages")
                }
                Some(EmailFolder::Sent) => format!("{GRAPH_API}/mailFolders/sentitems/messages"),
                Some(EmailFolder::Drafts) => format!("{GRAPH_API}/mailFolders/drafts/messages"),
                Some(EmailFolder::Archive) => format!("{GRAPH_API}/mailFolders/archive/messages"),
                Some(EmailFolder::Trash) => {
                    format!("{GRAPH_API}/mailFolders/deleteditems/messages")
                }
                _ => format!("{GRAPH_API}/messages"),
            };
            let skip: usize = page_token
                .and_then(|s| s.trim().parse::<usize>().ok())
                .unwrap_or(0);
            let mut url = url::Url::parse(&folder_path).map_err(|e| e.to_string())?;
            let q_trimmed = query.trim();
            {
                let mut q = url.query_pairs_mut();
                q.append_pair("$top", &limit.to_string());
                if skip > 0 && q_trimmed.is_empty() {
                    q.append_pair("$skip", &skip.to_string());
                }
                if !q_trimmed.is_empty() {
                    let escaped = q_trimmed.replace('"', "");
                    q.append_pair("$search", &format!("\"{escaped}\""));
                } else {
                    q.append_pair("$orderby", "receivedDateTime desc");
                    match folder {
                        Some(EmailFolder::Unread) => {
                            q.append_pair("$filter", "isRead eq false");
                        }
                        Some(EmailFolder::Starred) => {
                            q.append_pair("$filter", "flag/flagStatus eq 'flagged'");
                        }
                        _ => {}
                    }
                }
                let select = if include_body {
                    "id,subject,sender,toRecipients,ccRecipients,bodyPreview,body,receivedDateTime,isRead,flag,hasAttachments,conversationId"
                } else {
                    "id,subject,sender,toRecipients,bodyPreview,receivedDateTime,isRead,flag,hasAttachments,conversationId"
                };
                q.append_pair("$select", select);
            }
            let val = get_json_with(&client, cfg, &token, url.as_str())?;
            let messages: Vec<EmailSummary> = val["value"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .map(|v| {
                            let full = normalize_graph(v);
                            EmailSummary {
                                id: full.id,
                                thread_id: full.thread_id,
                                from: full.from,
                                to: full.to,
                                subject: full.subject,
                                snippet: full.snippet,
                                date: full.date,
                                unread: full.unread,
                                starred: full.starred,
                                labels: full.labels,
                                has_attachments: v["hasAttachments"].as_bool().unwrap_or(false),
                                body_text: if include_body {
                                    Some(full.body_text)
                                } else {
                                    None
                                },
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            let next_page_token = if val["@odata.nextLink"].as_str().is_some()
                && q_trimmed.is_empty()
                && !messages.is_empty()
            {
                Some((skip + messages.len()).to_string())
            } else {
                None
            };
            Ok(EmailListPage {
                gateway_id: String::new(),
                account_email: cfg.account_email.clone(),
                provider: cfg.provider,
                folder: effective_folder,
                query: q_trimmed.to_string(),
                messages,
                next_page_token,
                result_size_estimate: None,
            })
        }
    }
}

fn fetch_gmail_summaries_parallel(
    client: &reqwest::blocking::Client,
    cfg: &EmailConfig,
    token: &str,
    ids: &[String],
    include_body: bool,
) -> Result<Vec<EmailSummary>, String> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let workers = ids.len().min(6);
    let next_idx = std::sync::atomic::AtomicUsize::new(0);
    let results: Vec<std::sync::Mutex<Option<Result<EmailSummary, String>>>> = (0..ids.len())
        .map(|_| std::sync::Mutex::new(None))
        .collect();

    std::thread::scope(|s| {
        for _ in 0..workers {
            let next_idx = &next_idx;
            let results = &results;
            s.spawn(move || loop {
                let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                if idx >= ids.len() {
                    break;
                }
                let id = &ids[idx];
                let res = encode_api_segment(id).and_then(|encoded_id| {
                    if include_body {
                        get_json_with(
                            client,
                            cfg,
                            token,
                            &format!("{GMAIL_API}/messages/{encoded_id}?format=full"),
                        )
                        .map(|val| {
                            let full = normalize_gmail(&val);
                            EmailSummary {
                                id: full.id,
                                thread_id: full.thread_id,
                                from: full.from,
                                to: full.to,
                                subject: full.subject,
                                snippet: full.snippet,
                                date: full.date,
                                unread: full.unread,
                                starred: full.starred,
                                labels: full.labels,
                                has_attachments: !full.attachments.is_empty(),
                                body_text: Some(full.body_text),
                            }
                        })
                    } else {
                        let url = format!(
                            "{GMAIL_API}/messages/{encoded_id}?format=metadata&metadataHeaders=From&metadataHeaders=To&metadataHeaders=Subject&metadataHeaders=Date"
                        );
                        get_json_with(client, cfg, token, &url)
                            .map(|val| normalize_gmail_summary(&val))
                    }
                });
                if let Ok(mut slot) = results[idx].lock() {
                    *slot = Some(res);
                }
            });
        }
    });

    let mut out = Vec::with_capacity(ids.len());
    for slot in results {
        let res = slot
            .into_inner()
            .ok()
            .flatten()
            .unwrap_or_else(|| Err("Email fetch worker failed.".into()))?;
        out.push(res);
    }
    Ok(out)
}

/// List inbox messages (newest first) with full bodies (used by background
/// inbox poller and legacy callers).
#[allow(dead_code)]
pub fn list_messages(
    cfg: &EmailConfig,
    query: &str,
    limit: usize,
) -> Result<Vec<EmailMessage>, String> {
    let mut cfg_copy = cfg.clone();
    list_messages_mut(&mut cfg_copy, query, limit)
}

pub(crate) fn list_messages_mut(
    cfg: &mut EmailConfig,
    query: &str,
    limit: usize,
) -> Result<Vec<EmailMessage>, String> {
    let page = list_messages_page_mut(cfg, Some(EmailFolder::Inbox), query, limit, None, true)?;
    Ok(page
        .messages
        .into_iter()
        .map(|s| EmailMessage {
            id: s.id,
            thread_id: s.thread_id,
            from: s.from,
            to: s.to,
            subject: s.subject,
            snippet: s.snippet,
            body_text: s.body_text.unwrap_or_default(),
            date: s.date,
            unread: s.unread,
            starred: s.starred,
            labels: s.labels,
            ..Default::default()
        })
        .collect())
}

#[allow(dead_code)]
pub fn get_message(cfg: &EmailConfig, id: &str) -> Result<EmailMessage, String> {
    get_message_opts(cfg, id, None)
}

#[allow(dead_code)]
pub fn get_message_opts(
    cfg: &EmailConfig,
    id: &str,
    max_body_chars: Option<usize>,
) -> Result<EmailMessage, String> {
    let mut cfg_copy = cfg.clone();
    get_message_opts_mut(&mut cfg_copy, id, max_body_chars)
}

pub(crate) fn get_message_opts_mut(
    cfg: &mut EmailConfig,
    id: &str,
    max_body_chars: Option<usize>,
) -> Result<EmailMessage, String> {
    let id = id.trim();
    if id.is_empty() {
        return Err("Provide a message_id.".into());
    }
    let _ = encode_api_segment(id)?;
    let token = refresh_access_token_rotating(cfg)?;
    let mut msg = get_message_with_token(&http_client()?, cfg, &token, id)?;
    if let Some(max_chars) = max_body_chars {
        truncate_message_body(&mut msg, max_chars);
    }
    Ok(msg)
}

#[allow(dead_code)]
pub fn get_thread(
    cfg: &EmailConfig,
    thread_id: &str,
    max_body_chars: Option<usize>,
) -> Result<Vec<EmailMessage>, String> {
    let mut cfg_copy = cfg.clone();
    get_thread_mut(&mut cfg_copy, thread_id, max_body_chars)
}

pub(crate) fn get_thread_mut(
    cfg: &mut EmailConfig,
    thread_id: &str,
    max_body_chars: Option<usize>,
) -> Result<Vec<EmailMessage>, String> {
    let thread_id = thread_id.trim();
    if thread_id.is_empty() {
        return Err("Provide a thread_id.".into());
    }
    let encoded_thread_id = encode_api_segment(thread_id)?;
    let token = refresh_access_token_rotating(cfg)?;
    let client = http_client()?;
    let mut messages = match cfg.provider {
        EmailProvider::Gmail => {
            let val = get_json_with(
                &client,
                cfg,
                &token,
                &format!("{GMAIL_API}/threads/{encoded_thread_id}?format=full"),
            )?;
            val["messages"]
                .as_array()
                .map(|arr| arr.iter().map(normalize_gmail).collect())
                .unwrap_or_default()
        }
        EmailProvider::Outlook => {
            let mut url =
                url::Url::parse(&format!("{GRAPH_API}/messages")).map_err(|e| e.to_string())?;
            let escaped = thread_id.replace('\'', "''");
            url.query_pairs_mut()
                .append_pair("$filter", &format!("conversationId eq '{escaped}'"))
                .append_pair("$orderby", "receivedDateTime asc")
                .append_pair("$top", "30");
            let val = get_json_with(&client, cfg, &token, url.as_str())?;
            val["value"]
                .as_array()
                .map(|arr| arr.iter().map(normalize_graph).collect())
                .unwrap_or_default()
        }
    };
    if let Some(max_chars) = max_body_chars {
        for msg in &mut messages {
            truncate_message_body(msg, max_chars);
        }
    }
    Ok(messages)
}

#[allow(dead_code)]
pub fn modify_message(cfg: &EmailConfig, id: &str, action: EmailAction) -> Result<(), String> {
    let mut cfg_copy = cfg.clone();
    modify_message_mut(&mut cfg_copy, id, action)
}

pub(crate) fn modify_message_mut(
    cfg: &mut EmailConfig,
    id: &str,
    action: EmailAction,
) -> Result<(), String> {
    let id = id.trim();
    if id.is_empty() {
        return Err("Provide a message_id.".into());
    }
    let encoded_id = encode_api_segment(id)?;
    let token = refresh_access_token_rotating(cfg)?;
    match cfg.provider {
        EmailProvider::Gmail => match action {
            EmailAction::Trash => {
                post_json(
                    cfg,
                    &token,
                    &format!("{GMAIL_API}/messages/{encoded_id}/trash"),
                    &json!({}),
                )?;
                Ok(())
            }
            other => {
                let (add, remove): (Vec<&str>, Vec<&str>) = match other {
                    EmailAction::MarkRead => (vec![], vec!["UNREAD"]),
                    EmailAction::MarkUnread => (vec!["UNREAD"], vec![]),
                    EmailAction::Star => (vec!["STARRED"], vec![]),
                    EmailAction::Unstar => (vec![], vec!["STARRED"]),
                    EmailAction::Archive => (vec![], vec!["INBOX"]),
                    EmailAction::Trash => unreachable!(),
                };
                post_json(
                    cfg,
                    &token,
                    &format!("{GMAIL_API}/messages/{encoded_id}/modify"),
                    &json!({ "addLabelIds": add, "removeLabelIds": remove }),
                )?;
                Ok(())
            }
        },
        EmailProvider::Outlook => match action {
            EmailAction::MarkRead => {
                patch_json(
                    cfg,
                    &token,
                    &format!("{GRAPH_API}/messages/{encoded_id}"),
                    &json!({ "isRead": true }),
                )?;
                Ok(())
            }
            EmailAction::MarkUnread => {
                patch_json(
                    cfg,
                    &token,
                    &format!("{GRAPH_API}/messages/{encoded_id}"),
                    &json!({ "isRead": false }),
                )?;
                Ok(())
            }
            EmailAction::Star => {
                patch_json(
                    cfg,
                    &token,
                    &format!("{GRAPH_API}/messages/{encoded_id}"),
                    &json!({ "flag": { "flagStatus": "flagged" } }),
                )?;
                Ok(())
            }
            EmailAction::Unstar => {
                patch_json(
                    cfg,
                    &token,
                    &format!("{GRAPH_API}/messages/{encoded_id}"),
                    &json!({ "flag": { "flagStatus": "notFlagged" } }),
                )?;
                Ok(())
            }
            EmailAction::Archive => {
                post_json(
                    cfg,
                    &token,
                    &format!("{GRAPH_API}/messages/{encoded_id}/move"),
                    &json!({ "destinationId": "archive" }),
                )?;
                Ok(())
            }
            EmailAction::Trash => {
                post_json(
                    cfg,
                    &token,
                    &format!("{GRAPH_API}/messages/{encoded_id}/move"),
                    &json!({ "destinationId": "deleteditems" }),
                )?;
                Ok(())
            }
        },
    }
}

fn get_message_with_token(
    client: &reqwest::blocking::Client,
    cfg: &EmailConfig,
    token: &str,
    id: &str,
) -> Result<EmailMessage, String> {
    let encoded_id = encode_api_segment(id)?;
    match cfg.provider {
        EmailProvider::Gmail => {
            let val = get_json_with(
                client,
                cfg,
                token,
                &format!("{GMAIL_API}/messages/{encoded_id}?format=full"),
            )?;
            Ok(normalize_gmail(&val))
        }
        EmailProvider::Outlook => {
            let val = get_json_with(
                client,
                cfg,
                token,
                &format!("{GRAPH_API}/messages/{encoded_id}"),
            )?;
            Ok(normalize_graph(&val))
        }
    }
}

fn truncate_message_body(msg: &mut EmailMessage, max_chars: usize) {
    let max_chars = max_chars.max(200);
    if msg.body_text.chars().count() > max_chars {
        let clipped: String = msg.body_text.chars().take(max_chars).collect();
        msg.body_text = format!("{clipped}\n\n[… truncated at {max_chars} chars]");
        msg.body_truncated = true;
    }
}

/// Send a plain-text message. Returns the provider message id when given.
pub fn send_message(
    cfg: &EmailConfig,
    to: &str,
    subject: &str,
    body: &str,
) -> Result<String, String> {
    send_message_opts(
        cfg,
        &SendEmailOptions {
            to: to.to_string(),
            subject: subject.to_string(),
            body: body.to_string(),
            ..Default::default()
        },
    )
}

/// Send or reply to an email message (with optional CC and reply threading).
pub fn send_message_opts(cfg: &EmailConfig, opts: &SendEmailOptions) -> Result<String, String> {
    let mut cfg_copy = cfg.clone();
    send_message_opts_mut(&mut cfg_copy, opts)
}

pub(crate) fn send_message_opts_mut(
    cfg: &mut EmailConfig,
    opts: &SendEmailOptions,
) -> Result<String, String> {
    validate_header_value("To", &opts.to)?;
    validate_header_value("Cc", &opts.cc)?;
    validate_header_value("Subject", &opts.subject)?;
    let reply_id = opts
        .reply_to_message_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let encoded_reply_id = reply_id.map(encode_api_segment).transpose()?;
    if reply_id.is_none() && (opts.to.trim().is_empty() || !opts.to.contains('@')) {
        return Err("Provide a valid recipient email address.".into());
    }
    if reply_id.is_none() && opts.subject.trim().is_empty() {
        return Err("Provide a subject.".into());
    }
    let token = refresh_access_token_rotating(cfg)?;
    let client = http_client()?;
    match cfg.provider {
        EmailProvider::Gmail => {
            let mut to = opts.to.trim().to_string();
            let mut subject = opts.subject.trim().to_string();
            let mut thread_id = opts
                .thread_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let mut in_reply_to = String::new();
            let mut references = String::new();

            if let Some(rid) = reply_id {
                let orig = get_message_with_token(&client, cfg, &token, rid)?;
                if to.is_empty() {
                    let reply_target = if !orig.reply_to.trim().is_empty() {
                        &orig.reply_to
                    } else {
                        &orig.from
                    };
                    to = sanitize_inbound_header(reply_target);
                }
                if subject.is_empty() {
                    let s_owned = sanitize_inbound_header(orig.subject.trim());
                    let s = s_owned.trim();
                    subject = if s.to_ascii_lowercase().starts_with("re:") {
                        s.to_string()
                    } else {
                        format!("Re: {s}")
                    };
                }
                if thread_id.is_none() && !orig.thread_id.is_empty() {
                    thread_id = Some(orig.thread_id.clone());
                }
                if !orig.message_id_header.is_empty() {
                    in_reply_to = orig.message_id_header.clone();
                    references = orig.message_id_header;
                }
            }
            if to.is_empty() || !to.contains('@') {
                return Err("Provide a valid recipient email address.".into());
            }
            if subject.is_empty() {
                return Err("Provide a subject.".into());
            }
            let from = if cfg.account_email.trim().is_empty() {
                "me"
            } else {
                cfg.account_email.trim()
            };
            let raw_msg = build_rfc822_full(
                from,
                &to,
                opts.cc.trim(),
                &subject,
                &in_reply_to,
                &references,
                &opts.body,
            )?;
            let raw = base64_url_encode(raw_msg.as_bytes());
            let mut payload = json!({ "raw": raw });
            if let Some(tid) = thread_id {
                payload["threadId"] = Value::String(tid);
            }
            let val = post_json(cfg, &token, &format!("{GMAIL_API}/messages/send"), &payload)?;
            Ok(val["id"].as_str().unwrap_or_default().to_string())
        }
        EmailProvider::Outlook => {
            if let Some(encoded_rid) = encoded_reply_id {
                let payload = build_outlook_reply_payload(opts);
                let val = post_json(
                    cfg,
                    &token,
                    &format!("{GRAPH_API}/messages/{encoded_rid}/reply"),
                    &payload,
                )?;
                return Ok(val["id"].as_str().unwrap_or_default().to_string());
            }
            if opts.to.trim().is_empty() || !opts.to.contains('@') {
                return Err("Provide a valid recipient email address.".into());
            }
            if opts.subject.trim().is_empty() {
                return Err("Provide a subject.".into());
            }
            let to_recipients = parse_graph_recipients(&opts.to);
            let cc_recipients = parse_graph_recipients(&opts.cc);
            let mut msg = json!({
                "subject": opts.subject.trim(),
                "body": { "contentType": "Text", "content": opts.body },
                "toRecipients": to_recipients
            });
            if !cc_recipients.is_empty() {
                msg["ccRecipients"] = Value::Array(cc_recipients);
            }
            let payload = json!({ "message": msg, "saveToSentItems": true });
            let val = post_json(cfg, &token, &format!("{GRAPH_API}/sendMail"), &payload)?;
            Ok(val["id"].as_str().unwrap_or_default().to_string())
        }
    }
}

fn parse_graph_recipients(raw: &str) -> Vec<Value> {
    raw.split([';', ','])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|entry| {
            if let (Some(lt), Some(gt)) = (entry.rfind('<'), entry.rfind('>')) {
                if lt < gt {
                    let addr = entry[lt + 1..gt].trim();
                    let name = entry[..lt].trim().trim_matches('"');
                    if !addr.is_empty() {
                        return if name.is_empty() {
                            json!({ "emailAddress": { "address": addr } })
                        } else {
                            json!({ "emailAddress": { "name": name, "address": addr } })
                        };
                    }
                }
            }
            json!({ "emailAddress": { "address": entry } })
        })
        .collect()
}

fn build_outlook_reply_payload(opts: &SendEmailOptions) -> Value {
    let to_recipients = parse_graph_recipients(&opts.to);
    let cc_recipients = parse_graph_recipients(&opts.cc);
    let mut message = serde_json::Map::new();
    if !to_recipients.is_empty() {
        message.insert("toRecipients".into(), Value::Array(to_recipients));
    }
    if !cc_recipients.is_empty() {
        message.insert("ccRecipients".into(), Value::Array(cc_recipients));
    }
    if !opts.subject.trim().is_empty() {
        message.insert("subject".into(), Value::String(opts.subject.trim().into()));
    }
    let mut payload = json!({ "comment": opts.body });
    if !message.is_empty() {
        payload["message"] = Value::Object(message);
    }
    payload
}

fn validate_header_value(name: &str, value: &str) -> Result<(), String> {
    if value.contains(['\r', '\n', '\0']) {
        return Err(format!(
            "Invalid email {name} header: line breaks or NUL bytes are not allowed."
        ));
    }
    Ok(())
}

fn sanitize_inbound_header(value: &str) -> String {
    value
        .chars()
        .filter(|&c| !matches!(c, '\r' | '\n' | '\0'))
        .collect()
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn build_rfc822(from: &str, to: &str, subject: &str, body: &str) -> Result<String, String> {
    build_rfc822_full(from, to, "", subject, "", "", body)
}

pub fn build_rfc822_full(
    from: &str,
    to: &str,
    cc: &str,
    subject: &str,
    in_reply_to: &str,
    references: &str,
    body: &str,
) -> Result<String, String> {
    validate_header_value("From", from)?;
    validate_header_value("To", to)?;
    validate_header_value("Cc", cc)?;
    validate_header_value("Subject", subject)?;
    let mut out = format!("From: {from}\r\nTo: {to}\r\n");
    if !cc.trim().is_empty() {
        out.push_str(&format!("Cc: {}\r\n", cc.trim()));
    }
    out.push_str(&format!("Subject: {subject}\r\n"));
    let clean_in_reply_to = sanitize_inbound_header(in_reply_to);
    if !clean_in_reply_to.trim().is_empty() {
        out.push_str(&format!("In-Reply-To: {}\r\n", clean_in_reply_to.trim()));
    }
    let clean_references = sanitize_inbound_header(references);
    if !clean_references.trim().is_empty() {
        out.push_str(&format!("References: {}\r\n", clean_references.trim()));
    }
    out.push_str("MIME-Version: 1.0\r\nContent-Type: text/plain; charset=\"UTF-8\"\r\n\r\n");
    out.push_str(body);
    Ok(out)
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

/// Decode common HTML entities and strip invisible marketing preheader spacers
/// (combining grapheme joiner U+034F, zero-width joiners/spaces, BOM, soft hyphen).
pub fn decode_html_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            if let Some(semi_rel) = input[i..].find(';').filter(|&n| n <= 12) {
                let entity = &input[i + 1..i + semi_rel];
                let decoded = match entity {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    "nbsp" => Some(' '),
                    "ndash" => Some('–'),
                    "mdash" => Some('—'),
                    "hellip" => Some('…'),
                    "lsquo" => Some('‘'),
                    "rsquo" => Some('’'),
                    "ldquo" => Some('“'),
                    "rdquo" => Some('”'),
                    "zwnj" | "zwj" | "shy" => None,
                    s if s.starts_with("#x") || s.starts_with("#X") => {
                        u32::from_str_radix(&s[2..], 16)
                            .ok()
                            .and_then(char::from_u32)
                    }
                    s if s.starts_with('#') => s[1..].parse::<u32>().ok().and_then(char::from_u32),
                    _ => None,
                };
                if matches!(entity, "zwnj" | "zwj" | "shy") {
                    i += semi_rel + 1;
                    continue;
                }
                if let Some(ch) = decoded {
                    out.push(ch);
                    i += semi_rel + 1;
                    continue;
                }
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    strip_invisible_spacers(&out)
}

fn strip_invisible_spacers(input: &str) -> String {
    input
        .chars()
        .filter(|&c| {
            !matches!(
                c,
                '\u{034F}'
                    | '\u{200B}'
                    | '\u{200C}'
                    | '\u{200D}'
                    | '\u{200E}'
                    | '\u{200F}'
                    | '\u{2060}'
                    | '\u{FEFF}'
                    | '\u{00AD}'
            )
        })
        .collect()
}

pub fn clean_email_snippet(input: &str) -> String {
    let decoded = decode_html_entities(input);
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Convert an HTML email body into clean, readable plain text by stripping
/// `<style>`, `<script>`, `<head>`, comments, and tags while preserving line breaks.
pub fn html_to_readable_text(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let mut stripped = String::with_capacity(html.len());
    let mut i = 0;
    while i < html.len() {
        if html[i..].starts_with("<!--") {
            if let Some(end) = html[i + 4..].find("-->") {
                i += 4 + end + 3;
                continue;
            }
            break;
        }
        let mut skipped_block = false;
        for tag in ["<style", "<script", "<head", "<title"] {
            if lower[i..].starts_with(tag) {
                let close = format!("</{}", &tag[1..]);
                if let Some(end) = lower[i..].find(&close) {
                    if let Some(gt) = lower[i + end..].find('>') {
                        i += end + gt + 1;
                        skipped_block = true;
                        break;
                    }
                }
            }
        }
        if skipped_block {
            continue;
        }
        if html.as_bytes()[i] == b'<' {
            if let Some(gt) = html[i..].find('>') {
                let tag_raw = lower[i + 1..i + gt].trim();
                let tag_name = tag_raw
                    .trim_start_matches('/')
                    .split(|c: char| c.is_ascii_whitespace() || c == '/')
                    .next()
                    .unwrap_or("");
                if matches!(
                    tag_name,
                    "br" | "p"
                        | "div"
                        | "tr"
                        | "li"
                        | "h1"
                        | "h2"
                        | "h3"
                        | "h4"
                        | "h5"
                        | "h6"
                        | "hr"
                ) {
                    stripped.push('\n');
                } else if matches!(tag_name, "td" | "th") {
                    stripped.push(' ');
                }
                i += gt + 1;
                continue;
            }
        }
        let ch = html[i..].chars().next().unwrap();
        stripped.push(ch);
        i += ch.len_utf8();
    }

    let decoded = decode_html_entities(&stripped);
    let mut lines: Vec<String> = Vec::new();
    let mut prev_empty = false;
    for raw_line in decoded.lines() {
        let collapsed = raw_line.split_whitespace().collect::<Vec<_>>().join(" ");
        if collapsed.is_empty() {
            if !prev_empty && !lines.is_empty() {
                lines.push(String::new());
            }
            prev_empty = true;
        } else {
            lines.push(collapsed);
            prev_empty = false;
        }
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

fn gmail_body_for_mime(payload: &Value, wanted_mime: &str) -> String {
    if payload["mimeType"].as_str() == Some(wanted_mime) {
        if let Some(data) = payload["body"]["data"].as_str() {
            if let Some(text) = base64_url_decode(data) {
                if !text.trim().is_empty() {
                    return text;
                }
            }
        }
    }
    if let Some(parts) = payload["parts"].as_array() {
        for part in parts {
            let text = gmail_body_for_mime(part, wanted_mime);
            if !text.trim().is_empty() {
                return text;
            }
        }
    }
    String::new()
}

fn gmail_body(payload: &Value) -> String {
    let plain = gmail_body_for_mime(payload, "text/plain");
    if !plain.trim().is_empty() {
        return strip_invisible_spacers(&plain).trim().to_string();
    }
    let html = gmail_body_for_mime(payload, "text/html");
    if !html.trim().is_empty() {
        let readable = html_to_readable_text(&html);
        if !readable.trim().is_empty() {
            return readable;
        }
    }
    if let Some(data) = payload["body"]["data"].as_str() {
        if let Some(text) = base64_url_decode(data) {
            if payload["mimeType"]
                .as_str()
                .is_some_and(|m| m.contains("html"))
            {
                return html_to_readable_text(&text);
            }
            return strip_invisible_spacers(&text).trim().to_string();
        }
    }
    String::new()
}

fn collect_gmail_attachments(payload: &Value, out: &mut Vec<EmailAttachmentMeta>) {
    let filename = payload["filename"].as_str().unwrap_or_default().trim();
    if !filename.is_empty() {
        out.push(EmailAttachmentMeta {
            filename: filename.to_string(),
            mime_type: payload["mimeType"].as_str().unwrap_or_default().to_string(),
            size: payload["body"]["size"].as_u64().unwrap_or(0),
        });
    }
    if let Some(parts) = payload["parts"].as_array() {
        for part in parts {
            collect_gmail_attachments(part, out);
        }
    }
}

fn gmail_labels(val: &Value) -> Vec<String> {
    val["labelIds"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

pub fn normalize_gmail_summary(val: &Value) -> EmailSummary {
    let payload = &val["payload"];
    let headers = &payload["headers"];
    let labels = gmail_labels(val);
    let unread = labels.iter().any(|x| x == "UNREAD");
    let starred = labels.iter().any(|x| x == "STARRED");
    let snippet = clean_email_snippet(val["snippet"].as_str().unwrap_or_default());
    let mut attachments = Vec::new();
    collect_gmail_attachments(payload, &mut attachments);
    EmailSummary {
        id: val["id"].as_str().unwrap_or_default().to_string(),
        thread_id: val["threadId"].as_str().unwrap_or_default().to_string(),
        from: header_value(headers, "From"),
        to: header_value(headers, "To"),
        subject: header_value(headers, "Subject"),
        snippet,
        date: header_value(headers, "Date"),
        unread,
        starred,
        labels,
        has_attachments: !attachments.is_empty(),
        body_text: None,
    }
}

pub fn normalize_gmail(val: &Value) -> EmailMessage {
    let payload = &val["payload"];
    let headers = &payload["headers"];
    let labels = gmail_labels(val);
    let unread = labels.iter().any(|x| x == "UNREAD");
    let starred = labels.iter().any(|x| x == "STARRED");
    let snippet = clean_email_snippet(val["snippet"].as_str().unwrap_or_default());
    let mut body = gmail_body(payload);
    if body.trim().is_empty() {
        body = snippet.clone();
    }
    let mut attachments = Vec::new();
    collect_gmail_attachments(payload, &mut attachments);
    EmailMessage {
        id: val["id"].as_str().unwrap_or_default().to_string(),
        thread_id: val["threadId"].as_str().unwrap_or_default().to_string(),
        from: header_value(headers, "From"),
        to: header_value(headers, "To"),
        cc: header_value(headers, "Cc"),
        reply_to: header_value(headers, "Reply-To"),
        message_id_header: header_value(headers, "Message-ID"),
        subject: header_value(headers, "Subject"),
        snippet,
        body_text: body,
        date: header_value(headers, "Date"),
        unread,
        starred,
        labels,
        attachments,
        body_truncated: false,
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
    let cc = val["ccRecipients"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|r| r["emailAddress"]["address"].as_str())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    let snippet = clean_email_snippet(val["bodyPreview"].as_str().unwrap_or_default());
    let body = match val["body"]["contentType"].as_str() {
        Some("text") => {
            strip_invisible_spacers(val["body"]["content"].as_str().unwrap_or_default())
                .trim()
                .to_string()
        }
        Some("html") => {
            let converted =
                html_to_readable_text(val["body"]["content"].as_str().unwrap_or_default());
            if converted.trim().is_empty() {
                snippet.clone()
            } else {
                converted
            }
        }
        _ => snippet.clone(),
    };
    let unread = !val["isRead"].as_bool().unwrap_or(false);
    let starred = val["flag"]["flagStatus"].as_str() == Some("flagged");
    let mut labels = Vec::new();
    if unread {
        labels.push("UNREAD".to_string());
    }
    if starred {
        labels.push("STARRED".to_string());
    }
    EmailMessage {
        id: val["id"].as_str().unwrap_or_default().to_string(),
        thread_id: val["conversationId"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        from,
        to,
        cc,
        reply_to: String::new(),
        message_id_header: val["internetMessageId"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        subject: val["subject"].as_str().unwrap_or_default().to_string(),
        snippet,
        body_text: body,
        date: val["receivedDateTime"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        unread,
        starred,
        labels,
        attachments: Vec::new(),
        body_truncated: false,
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

    fn test_sign_in() -> EmailSignIn {
        let mut config = cfg(EmailProvider::Gmail);
        config.redirect_uri = "http://127.0.0.1:0/oauth/email".into();
        EmailSignIn::start(&config, Arc::new(AtomicBool::new(false))).unwrap()
    }

    fn callback(addr: std::net::SocketAddr, target: &str) -> String {
        let mut stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        write!(stream, "GET {target} HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    }

    #[test]
    fn browser_callback_rejects_wrong_state_then_accepts_matching_code() {
        let session = test_sign_in();
        let addr = session.listener.local_addr().unwrap();
        let state = session.state.clone();
        let url = url::Url::parse(&session.url).unwrap();
        let challenge = base64_url_encode(&Sha256::digest(session.verifier.as_bytes()));
        assert!(url
            .query_pairs()
            .any(|(k, v)| k == "code_challenge" && v == challenge));
        assert_eq!(session.verifier.len(), 43);
        let worker = std::thread::spawn(move || session.wait_code(Duration::from_secs(3)));
        assert!(callback(addr, "/oauth/email?state=wrong&code=bad").starts_with("HTTP/1.1 400"));
        assert!(callback(
            addr,
            &format!("/oauth/email?state={state}&code=hello%2Bworld")
        )
        .contains("Authorization received"));
        assert_eq!(worker.join().unwrap().unwrap(), "hello+world");
        assert!(TcpListener::bind(addr).is_ok());
    }

    #[test]
    fn browser_callback_handles_delayed_split_request_and_empty_preconnect() {
        let session = test_sign_in();
        let addr = session.listener.local_addr().unwrap();
        let state = session.state.clone();
        let worker = std::thread::spawn(move || session.wait_code(Duration::from_secs(5)));

        // Simulate Chrome/Brave opening and closing a speculative empty socket.
        {
            let _preconnect = TcpStream::connect(addr).unwrap();
        }
        // Simulate favicon request followed by a delayed, split HTTP GET callback
        // (regression test for Windows Winsock2 non-blocking socket inheritance).
        assert!(callback(addr, "/favicon.ico").starts_with("HTTP/1.1 404"));

        let mut stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        std::thread::sleep(Duration::from_millis(120));
        write!(stream, "GET /oauth/email?state={state}&code=delayed_").unwrap();
        stream.flush().unwrap();
        std::thread::sleep(Duration::from_millis(60));
        write!(stream, "ok HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
        stream.flush().unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        assert!(
            response.contains("Authorization received"),
            "got: {response}"
        );
        assert_eq!(worker.join().unwrap().unwrap(), "delayed_ok");
    }

    #[test]
    fn browser_callback_handles_denial_cancel_timeout_and_port_conflicts() {
        let session = test_sign_in();
        let addr = session.listener.local_addr().unwrap();
        let mut config = session.cfg.clone();
        config.redirect_uri = format!("http://127.0.0.1:{}/oauth/email", addr.port());
        assert!(EmailSignIn::start(&config, Arc::new(AtomicBool::new(false))).is_err());
        let state = session.state.clone();
        let worker = std::thread::spawn(move || session.wait_code(Duration::from_secs(3)));
        callback(
            addr,
            &format!("/oauth/email?state={state}&error=access_denied"),
        );
        assert!(worker.join().unwrap().unwrap_err().contains("declined"));
        let session = test_sign_in();
        session.cancel.store(true, Ordering::Relaxed);
        assert!(session
            .wait_code(Duration::from_secs(1))
            .unwrap_err()
            .contains("cancelled"));
        let session = test_sign_in();
        assert!(session
            .wait_code(Duration::ZERO)
            .unwrap_err()
            .contains("timed out"));
    }

    #[test]
    fn browser_sign_in_requires_loopback_and_generates_unique_state() {
        let first = test_sign_in();
        let second = test_sign_in();
        assert_ne!(first.state, second.state);
        assert_ne!(first.verifier, second.verifier);
        let mut config = cfg(EmailProvider::Outlook);
        config.client_secret.clear();
        assert!(config.validate_connect().is_ok());
        config.redirect_uri = "http://example.com/oauth/email".into();
        assert!(EmailSignIn::start(&config, Arc::new(AtomicBool::new(false))).is_err());
    }

    #[test]
    fn bundled_registration_is_provider_scoped_and_missing_is_not_connected() {
        assert!(EmailConfig::from_registration(EmailProvider::Gmail, " ", "x").is_none());
        let gmail =
            EmailConfig::from_registration(EmailProvider::Gmail, " google-id ", " desktop-value ")
                .unwrap();
        assert_eq!(gmail.client_id, "google-id");
        assert_eq!(gmail.client_secret, "desktop-value");
        assert!(gmail.validate_connected().is_err());
        let outlook =
            EmailConfig::from_registration(EmailProvider::Outlook, "ms-id", "must-not-bundle")
                .unwrap();
        assert!(outlook.client_secret.is_empty());
        assert_eq!(outlook.provider, EmailProvider::Outlook);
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
        let raw = build_rfc822("a@x.io", "b@y.io", "Hi", "Body").unwrap();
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

    #[test]
    fn html_cleaning_and_entity_decoding_work() {
        let html = "<html><head><style>body{color:red}</style></head><body><div>Hello &amp; welcome&#39;s</div><p>Line 2 &ndash; done<br/>Line 3</p></body></html>";
        let clean = html_to_readable_text(html);
        assert_eq!(clean, "Hello & welcome's\n\nLine 2 – done\nLine 3");

        let noisy =
            "Deals keep coming.\u{034F}\u{200C} \u{034F}\u{200C}  What&#39;s New &amp; More";
        assert_eq!(
            clean_email_snippet(noisy),
            "Deals keep coming. What's New & More"
        );
    }

    #[test]
    fn compose_gmail_query_handles_folders_and_search() {
        assert_eq!(compose_gmail_query(None, ""), "in:inbox");
        assert_eq!(compose_gmail_query(None, "from:github"), "from:github");
        assert_eq!(
            compose_gmail_query(Some(EmailFolder::Unread), ""),
            "in:inbox is:unread"
        );
        assert_eq!(
            compose_gmail_query(Some(EmailFolder::Starred), "invoice"),
            "is:starred (invoice)"
        );
        assert_eq!(compose_gmail_query(Some(EmailFolder::All), ""), "");
    }

    #[test]
    fn normalizes_html_only_gmail_with_attachments_and_reply_rfc822() {
        let gmail = json!({
            "id": "m2", "threadId": "t2", "snippet": "What&#39;s up",
            "labelIds": ["INBOX", "STARRED"],
            "payload": {
                "headers": [
                    {"name": "From", "value": "Sender <s@x.io>"},
                    {"name": "Cc", "value": "c@x.io"},
                    {"name": "Message-ID", "value": "<abc@x.io>"},
                    {"name": "Subject", "value": "Invoice"}
                ],
                "parts": [
                    {"mimeType": "text/html", "body": {"data": base64_url_encode(b"<style>p{}</style><p>Total: $42 &amp; tax</p>")}},
                    {"mimeType": "application/pdf", "filename": "invoice.pdf", "body": {"size": 12345}}
                ]
            }
        });
        let msg = normalize_gmail(&gmail);
        assert_eq!(msg.body_text, "Total: $42 & tax");
        assert_eq!(msg.snippet, "What's up");
        assert!(msg.starred);
        assert!(!msg.unread);
        assert_eq!(msg.cc, "c@x.io");
        assert_eq!(msg.message_id_header, "<abc@x.io>");
        assert_eq!(msg.attachments.len(), 1);
        assert_eq!(msg.attachments[0].filename, "invoice.pdf");

        let raw = build_rfc822_full(
            "me@x.io",
            "s@x.io",
            "c@x.io",
            "Re: Invoice",
            "<abc@x.io>",
            "<abc@x.io>",
            "Thanks!",
        )
        .unwrap();
        assert!(raw.contains("Cc: c@x.io\r\n"));
        assert!(raw.contains("In-Reply-To: <abc@x.io>\r\n"));
        assert!(raw.contains("References: <abc@x.io>\r\n"));
    }

    #[test]
    fn rfc822_rejects_crlf_and_nul_in_headers_and_strips_inbound_threading() {
        for (from, to, cc, subject) in [
            ("me@x.io\r\nBcc: evil@y.io", "s@x.io", "", "Hi"),
            ("me@x.io", "s@x.io\nBcc: evil@y.io", "", "Hi"),
            ("me@x.io", "s@x.io", "c@x.io\r\nBcc: evil@y.io", "Hi"),
            ("me@x.io", "s@x.io", "", "Hi\r\nX-Injected: yes"),
            ("me@x.io", "s@x.io", "", "Hi\0null"),
        ] {
            let res = build_rfc822_full(from, to, cc, subject, "", "", "Body");
            assert!(res.is_err());
        }

        // Inbound threading headers have CR/LF/NUL stripped rather than failing.
        let raw = build_rfc822_full(
            "me@x.io",
            "s@x.io",
            "",
            "Re: Hello",
            "<id1@x.io>\r\nBcc: evil@y.io",
            "<id1@x.io>\n\0<id2@x.io>",
            "Body",
        )
        .unwrap();
        assert!(raw.contains("In-Reply-To: <id1@x.io>Bcc: evil@y.io\r\n"));
        assert!(raw.contains("References: <id1@x.io><id2@x.io>\r\n"));
        assert!(!raw.contains("\r\nBcc:"));
    }

    #[test]
    fn encode_api_segment_rejects_traversal_and_encodes_unsafe_chars() {
        let s1 = encode_api_segment("18f3a9b2c1d4e5f6").unwrap();
        assert_eq!(s1, "18f3a9b2c1d4e5f6");
        let s2 = encode_api_segment("AAMkAGI2TG93AAA=").unwrap();
        assert_eq!(s2, "AAMkAGI2TG93AAA%3D");
        let s3 = encode_api_segment("id+with%2f").unwrap();
        assert_eq!(s3, "id%2Bwith%252f");

        for bad in [
            "",
            ".",
            "..",
            "../other",
            "a..b",
            "a/b",
            "a\\b",
            "id?format=raw",
            "id#frag",
            "id with space",
            " id",
            "id\r\n",
            "id\0",
        ] {
            assert!(encode_api_segment(bad).is_err(), "bad id: {bad:?}");
        }
    }

    #[test]
    fn outlook_reply_payload_keeps_threading_even_with_recipients() {
        let bare = build_outlook_reply_payload(&SendEmailOptions {
            body: "Got it".into(),
            reply_to_message_id: Some("msg-1".into()),
            ..Default::default()
        });
        assert_eq!(bare["comment"], "Got it");
        assert!(bare.get("message").is_none());

        let populated = build_outlook_reply_payload(&SendEmailOptions {
            to: "Alice <alice@example.com>".into(),
            cc: "bob@example.com, Carol <carol@example.com>".into(),
            subject: "Re: Quarterly Plan".into(),
            body: "Sounds good!".into(),
            reply_to_message_id: Some("msg-1".into()),
            ..Default::default()
        });
        assert_eq!(populated["comment"], "Sounds good!");
        let msg = &populated["message"];
        let to0 = &msg["toRecipients"][0]["emailAddress"];
        assert_eq!(to0["address"], "alice@example.com");
        assert_eq!(to0["name"], "Alice");
        let cc = &msg["ccRecipients"];
        assert_eq!(cc[0]["emailAddress"]["address"], "bob@example.com");
        assert_eq!(cc[1]["emailAddress"]["address"], "carol@example.com");
        assert_eq!(msg["subject"], "Re: Quarterly Plan");
    }

    #[test]
    fn rotated_refresh_token_updates_email_config() {
        let mut config = EmailConfig {
            refresh_token: "old_rt".into(),
            ..cfg(EmailProvider::Outlook)
        };
        let same = TokenSet {
            access_token: "at1".into(),
            refresh_token: None,
        };
        assert!(!apply_rotated_refresh_token(&mut config, &same));
        assert_eq!(config.refresh_token, "old_rt");

        let rotated = TokenSet {
            access_token: "at2".into(),
            refresh_token: Some("new_rt".into()),
        };
        assert!(apply_rotated_refresh_token(&mut config, &rotated));
        assert_eq!(config.refresh_token, "new_rt");
    }
}
