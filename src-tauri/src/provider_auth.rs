//! A dedicated, cancellable CLI login. Credentials stay with Antigravity's
//! keyring; raw terminal output and pasted codes never enter app events/logs.
use portable_pty::{native_pty_system, Child, MasterPty, PtySize};
use serde::{Deserialize, Serialize};
use std::{
    io::{Read, Write},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tauri::{Manager, State};

#[derive(Default)]
struct TerminalReplies(String);
impl vt100::Callbacks for TerminalReplies {
    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        i1: Option<u8>,
        _i2: Option<u8>,
        params: &[&[u16]],
        c: char,
    ) {
        if i1.is_none() && c == 'n' && params.first() == Some(&&[6][..]) {
            let (row, col) = screen.cursor_position();
            self.0.push_str(&format!("\x1b[{};{}R", row + 1, col + 1));
        } else if i1.is_none() && c == 'c' {
            self.0.push_str("\x1b[?1;2c");
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Snapshot {
    pub phase: &'static str,
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_code: Option<String>,
    pub message: &'static str,
}
struct Session {
    id: String,
    snapshot: Mutex<Snapshot>,
    writer: Mutex<Box<dyn Write + Send>>,
    child: Mutex<Option<Box<dyn Child + Send + Sync>>>,
    _master: Mutex<Box<dyn MasterPty + Send>>,
}
fn is_active_phase(phase: &str) -> bool {
    matches!(
        phase,
        "starting" | "browser" | "device" | "code" | "verifying"
    )
}
impl Session {
    fn active(&self) -> bool {
        is_active_phase(
            self.snapshot
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .phase,
        )
    }
    fn finish(&self, phase: &'static str, message: &'static str) {
        {
            let mut state = self
                .snapshot
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if !is_active_phase(state.phase) {
                return;
            }
            *state = Snapshot {
                phase,
                url: None,
                device_code: None,
                message,
            };
        }
        self.stop();
    }
    fn stop(&self) {
        if let Some(mut child) = self
            .child
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            if child.try_wait().ok().flatten().is_none() {
                #[cfg(windows)]
                if let Some(pid) = child.process_id() {
                    crate::runner::terminate_tree(pid);
                }
                let _ = child.kill();
            }
            let _ = child.wait();
        }
    }
    fn write(&self, text: &str) -> Result<(), String> {
        let mut writer = self
            .writer
            .lock()
            .map_err(|_| "Sign-in input is unavailable.")?;
        writer
            .write_all(text.as_bytes())
            .and_then(|_| writer.flush())
            .map_err(|_| "The sign-in session ended. Start again.".into())
    }
    fn child_success(&self) -> Option<bool> {
        let mut guard = self
            .child
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let child = guard.as_mut()?;
        match child.try_wait() {
            Ok(Some(status)) => {
                guard.take();
                Some(status.success())
            }
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeAuthStatus {
    #[serde(default)]
    pub logged_in: bool,
    #[serde(default)]
    pub auth_method: Option<String>,
    #[serde(default)]
    pub api_provider: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub org_name: Option<String>,
    #[serde(default)]
    pub subscription_type: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexAuthStatus {
    pub logged_in: bool,
    /// "chatgpt" | "api_key" | "env" | "file"
    pub method: Option<String>,
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAccountStatus {
    pub signed_in: bool,
    /// "oauth" | "api_key" | "env" | "subq" | "file"
    pub method: Option<String>,
    pub detail: Option<String>,
}
#[derive(Default)]
pub struct AuthState(Mutex<Option<Arc<Session>>>);
impl AuthState {
    pub fn shutdown(&self) {
        if let Some(session) = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            session.finish("cancelled", "Sign-in cancelled.");
        }
    }
    fn session(&self, id: &str) -> Result<Arc<Session>, String> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .filter(|s| s.id == id)
            .cloned()
            .ok_or_else(|| "This sign-in session has ended. Start again.".into())
    }
}

fn authorization_url(screen: &str) -> Option<String> {
    let start = screen.find("https://accounts.google.com/")?;
    // The TUI can wrap its URL. Stop at its separator or explanatory text.
    let url: String = screen[start..]
        .lines()
        .map(str::trim)
        .take_while(|line| !line.is_empty() && line.bytes().all(|b| b.is_ascii_graphic()))
        .collect();
    let parsed = tauri::Url::parse(&url).ok()?;
    (parsed.scheme() == "https"
        && parsed.host_str() == Some("accounts.google.com")
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.query_pairs().any(|(key, _)| key == "state")
        && parsed.query_pairs().any(|(key, _)| key == "code_challenge"))
    .then_some(url)
}
fn login_error(screen: &str) -> bool {
    let text = screen.to_ascii_lowercase();
    [
        "got an error:",
        "token exchange failed",
        "authentication failed",
        "invalid_grant",
        "failed to sign in",
    ]
    .iter()
    .any(|needle| text.contains(needle))
}
fn valid_code(code: &str) -> bool {
    (10..=4096).contains(&code.len())
        && code
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/-_.~".contains(&b))
}

// `agy models` requires a valid account and never starts an agent turn. Checking
// its exit status avoids guessing success from a disappearing code prompt.
fn verified(path: &std::path::Path, session: &Session) -> bool {
    let mut cmd = Command::new(path);
    cmd.arg("models")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let Ok(mut child) = cmd.spawn() else {
        return false;
    };
    let start = Instant::now();
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return status.success();
        }
        if !session.active() || start.elapsed() > Duration::from_secs(8) {
            #[cfg(windows)]
            crate::runner::terminate_tree(child.id());
            let _ = child.kill();
            let _ = child.wait();
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[tauri::command]
pub fn antigravity_login_start(
    app: tauri::AppHandle,
    state: State<AuthState>,
    id: String,
) -> Result<(), String> {
    uuid::Uuid::parse_str(&id).map_err(|_| "Invalid sign-in session.")?;
    let path = crate::providers::Provider::Antigravity
        .resolve()
        .ok_or("Install the Antigravity CLI first.")?;
    let workspace = app
        .path()
        .app_local_data_dir()
        .map_err(|_| "Could not open app data.")?
        .join("sign-in");
    std::fs::create_dir_all(&workspace).map_err(|_| "Could not prepare sign-in.")?;
    let pair = native_pty_system()
        .openpty(PtySize {
            rows: 60,
            cols: 160,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|_| "Could not start sign-in terminal.")?;
    let log_path = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let mut cmd = if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
    {
        let mut cmd = portable_pty::CommandBuilder::new("powershell");
        cmd.args([
            "-NoLogo",
            "-NoProfile",
            "-Command",
            "& $env:VELUM_AUTH_CLI --log-file $env:VELUM_AUTH_LOG; exit $LASTEXITCODE",
        ]);
        cmd.env("VELUM_AUTH_CLI", &path);
        cmd.env("VELUM_AUTH_LOG", log_path);
        cmd
    } else {
        let mut cmd = crate::pty::build_command(&path);
        cmd.args(["--log-file", log_path]);
        cmd
    };
    cmd.cwd(&workspace);
    // Use the CLI's documented manual-code flow, with browser opening controlled
    // by the dialog. This does not alter the user's global environment.
    cmd.env("SSH_CONNECTION", "127.0.0.1 1 127.0.0.1 22");
    let writer = pair
        .master
        .take_writer()
        .map_err(|_| "Could not attach sign-in input.")?;
    let mut reader = pair
        .master
        .try_clone_reader()
        .map_err(|_| "Could not read sign-in progress.")?;
    let mut guard = state
        .0
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(previous) = guard.take() {
        previous.finish("cancelled", "Sign-in restarted.");
    }
    let child = pair
        .slave
        .spawn_command(cmd)
        .map_err(|_| "Could not launch Antigravity sign-in.")?;
    let session = Arc::new(Session {
        id,
        snapshot: Mutex::new(Snapshot {
            phase: "starting",
            url: None,
            device_code: None,
            message: "Preparing Google sign-in…",
        }),
        writer: Mutex::new(writer),
        child: Mutex::new(Some(child)),
        _master: Mutex::new(pair.master),
    });
    *guard = Some(session.clone());
    drop(guard);
    let reading = session.clone();
    std::thread::spawn(move || {
        let mut parser = vt100::Parser::new_with_callbacks(60, 160, 0, TerminalReplies::default());
        let mut buf = [0; 8192];
        let mut selected = false;
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 || !reading.active() {
                break;
            }
            parser.process(&buf[..n]);
            let replies = std::mem::take(&mut parser.callbacks_mut().0);
            if !replies.is_empty() && reading.write(&replies).is_err() {
                break;
            }
            let screen = parser.screen().contents();
            if login_error(&screen) {
                reading.finish("error", "Google could not accept that sign-in. Start again for a fresh code, and check your connection if it keeps failing.");
                break;
            }
            if !selected
                && screen.contains("Select login method:")
                && screen.contains("> 1. Google OAuth")
            {
                selected = true;
                if reading.write("\r").is_err() {
                    break;
                }
            }
            if screen.contains("authorization code") {
                if let Some(url) = authorization_url(&screen) {
                    let mut state = reading
                        .snapshot
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if state.phase == "starting" {
                        *state = Snapshot {
                            phase: "code",
                            url: Some(url),
                            device_code: None,
                            message: "Sign in with Google, then paste the code from your browser.",
                        };
                    }
                }
            }
        }
        reading.finish(
            "error",
            "The sign-in process closed. Start again to get a fresh code.",
        );
    });
    std::thread::spawn(move || {
        let started = Instant::now();
        let mut checking_since = None;
        // Also recognizes an account already saved in the CLI's keyring.
        if verified(&path, &session) {
            session.finish("complete", "Antigravity is connected.");
            return;
        }
        loop {
            if !session.active() {
                break;
            }
            let phase = session
                .snapshot
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .phase;
            if phase == "verifying" {
                let since = checking_since.get_or_insert_with(Instant::now);
                if verified(&path, &session) {
                    session.finish("complete", "Antigravity is connected.");
                    break;
                }
                if since.elapsed() > Duration::from_secs(60) {
                    session.finish("error", "We could not verify the account. Check your connection and start again with a fresh code.");
                    break;
                }
            }
            if phase == "starting" && started.elapsed() > Duration::from_secs(30) {
                session.finish("error", "Antigravity needs its first-launch setup. Open its Terminal view, finish the theme and workspace prompts, then try Sign in again.");
                break;
            }
            if started.elapsed() > Duration::from_secs(600) {
                session.finish(
                    "error",
                    "This sign-in expired. Start again to get a fresh code.",
                );
                break;
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });
    Ok(())
}
#[tauri::command]
pub fn antigravity_login_status(state: State<AuthState>, id: String) -> Result<Snapshot, String> {
    Ok(state
        .session(&id)?
        .snapshot
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone())
}
#[tauri::command]
pub fn antigravity_login_submit(
    state: State<AuthState>,
    id: String,
    code: String,
) -> Result<(), String> {
    let code = code.trim();
    if !valid_code(code) {
        return Err(
            "Paste only the authorization code shown by Google, without a URL or extra text."
                .into(),
        );
    }
    let session = state.session(&id)?;
    {
        let mut state = session
            .snapshot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.phase != "code" {
            return Err(
                "This sign-in is not waiting for a code. Start again if it expired.".into(),
            );
        }
        state.phase = "verifying";
        state.url = None;
        state.message = "Checking your sign-in…";
    }
    // Bracketed paste makes the TUI treat this as one paste, followed by Enter.
    if let Err(error) = session.write(&format!("\x1b[200~{code}\x1b[201~\r")) {
        session.finish("error", "The sign-in session ended. Start again.");
        return Err(error);
    }
    Ok(())
}
#[tauri::command]
pub fn antigravity_login_cancel(state: State<AuthState>, id: String) {
    let mut guard = state
        .0
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if guard.as_ref().is_some_and(|s| s.id == id) {
        if let Some(session) = guard.take() {
            session.finish("cancelled", "Sign-in cancelled.");
        }
    }
}

fn hidden_command(path: &std::path::Path) -> Command {
    let mut cmd = Command::new(path);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd
}

fn wait_for_output(
    mut child: std::process::Child,
    timeout: Duration,
) -> Option<std::process::Output> {
    let start = Instant::now();
    loop {
        if let Ok(Some(_)) = child.try_wait() {
            return child.wait_with_output().ok();
        }
        if start.elapsed() > timeout {
            #[cfg(windows)]
            crate::runner::terminate_tree(child.id());
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn read_claude_auth_status(path: &std::path::Path) -> Result<ClaudeAuthStatus, String> {
    let mut cmd = hidden_command(path);
    cmd.args(["auth", "status"]);
    let child = cmd
        .spawn()
        .map_err(|_| "Could not run Claude CLI to check sign-in status.".to_string())?;
    let output = wait_for_output(child, Duration::from_secs(6))
        .ok_or_else(|| "Timed out checking Claude sign-in status.".to_string())?;
    if let Ok(status) = serde_json::from_slice::<ClaudeAuthStatus>(&output.stdout) {
        return Ok(status);
    }
    Ok(ClaudeAuthStatus {
        logged_in: output.status.success(),
        ..ClaudeAuthStatus::default()
    })
}

pub(crate) fn claude_is_authenticated(path: &std::path::Path) -> bool {
    read_claude_auth_status(path).is_ok_and(|s| s.logged_in)
}

pub fn claude_auth_status_sync() -> Result<ClaudeAuthStatus, String> {
    let path = crate::providers::Provider::Claude
        .resolve()
        .ok_or("Install the Claude CLI first.")?;
    read_claude_auth_status(&path)
}

pub fn claude_auth_logout_sync() -> Result<ClaudeAuthStatus, String> {
    let path = crate::providers::Provider::Claude
        .resolve()
        .ok_or("Install the Claude CLI first.")?;
    let mut cmd = hidden_command(&path);
    cmd.args(["auth", "logout"]);
    let child = cmd
        .spawn()
        .map_err(|_| "Could not run Claude sign-out.".to_string())?;
    let output = wait_for_output(child, Duration::from_secs(6))
        .ok_or_else(|| "Timed out signing out of Claude.".to_string())?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if err.is_empty() {
            "Could not sign out of Claude.".to_string()
        } else {
            err
        });
    }
    crate::provider_models::invalidate(crate::providers::Provider::Claude);
    read_claude_auth_status(&path)
}

/// Checks whether Antigravity CLI already has a valid account in its keyring.
pub fn antigravity_is_authenticated_sync() -> bool {
    let Some(path) = crate::providers::Provider::Antigravity.resolve() else {
        return false;
    };
    let mut cmd = hidden_command(&path);
    cmd.arg("models");
    let Ok(child) = cmd.spawn() else {
        return false;
    };
    wait_for_output(child, Duration::from_secs(4)).is_some_and(|out| out.status.success())
}

fn parse_codex_login_status(text: &str, exit_ok: bool) -> CodexAuthStatus {
    let lower = text.to_ascii_lowercase();
    if lower.contains("not logged in") || lower.contains("logged out") {
        return CodexAuthStatus::default();
    }
    if lower.contains("chatgpt") {
        return CodexAuthStatus {
            logged_in: true,
            method: Some("chatgpt".into()),
            detail: Some("ChatGPT OAuth".into()),
        };
    }
    if lower.contains("api key") || lower.contains("openai_api_key") {
        return CodexAuthStatus {
            logged_in: true,
            method: Some("api_key".into()),
            detail: Some("API key".into()),
        };
    }
    if exit_ok && lower.contains("logged in") {
        return CodexAuthStatus {
            logged_in: true,
            method: Some("oauth".into()),
            detail: Some("Authenticated".into()),
        };
    }
    CodexAuthStatus::default()
}

/// Checks Codex CLI authentication via `codex login status`, falling back to
/// `OPENAI_API_KEY` or `~/.codex/auth.json`.
pub fn codex_auth_status_sync() -> CodexAuthStatus {
    if let Some(path) = crate::providers::Provider::Codex.resolve() {
        let mut cmd = hidden_command(&path);
        cmd.args(["login", "status"]);
        if let Ok(child) = cmd.spawn() {
            if let Some(output) = wait_for_output(child, Duration::from_secs(4)) {
                let combined = format!(
                    "{}\n{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
                let parsed = parse_codex_login_status(&combined, output.status.success());
                if parsed.logged_in || combined.to_ascii_lowercase().contains("not logged in") {
                    return parsed;
                }
            }
        }
    }
    if std::env::var("OPENAI_API_KEY").is_ok_and(|k| !k.trim().is_empty()) {
        return CodexAuthStatus {
            logged_in: true,
            method: Some("env".into()),
            detail: Some("OPENAI_API_KEY".into()),
        };
    }
    let home = crate::pty::home_dir();
    let auth_file = home.join(".codex").join("auth.json");
    if let Ok(bytes) = std::fs::read(&auth_file) {
        if bytes.len() > 2 && bytes.len() <= 65536 {
            let text = String::from_utf8_lossy(&bytes);
            let is_oauth = text.contains("access_token") || text.contains("refresh_token");
            return CodexAuthStatus {
                logged_in: true,
                method: Some(if is_oauth { "chatgpt" } else { "file" }.into()),
                detail: Some(if is_oauth {
                    "ChatGPT OAuth".into()
                } else {
                    "auth.json".into()
                }),
            };
        }
    }
    CodexAuthStatus::default()
}

pub fn codex_auth_logout_sync() -> Result<CodexAuthStatus, String> {
    let path = crate::providers::Provider::Codex
        .resolve()
        .ok_or("Install the Codex CLI first.")?;
    let mut cmd = hidden_command(&path);
    cmd.arg("logout");
    let child = cmd
        .spawn()
        .map_err(|_| "Could not run Codex sign-out.".to_string())?;
    let output = wait_for_output(child, Duration::from_secs(6))
        .ok_or_else(|| "Timed out signing out of Codex.".to_string())?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if err.is_empty() {
            "Could not sign out of Codex.".to_string()
        } else {
            err
        });
    }
    crate::provider_models::invalidate(crate::providers::Provider::Codex);
    Ok(codex_auth_status_sync())
}

/// Parses an OpenCode/MiMo-style `auth.json` object (`{ "provider": { "type": "oauth"|"api", ... } }`).
/// Returns `(provider_names, has_oauth)` when at least one non-empty entry exists.
fn parse_auth_store_json(bytes: &[u8]) -> Option<(Vec<String>, bool)> {
    if bytes.len() <= 2 || bytes.len() > 262_144 {
        return None;
    }
    let val: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let obj = val.as_object()?;
    if obj.is_empty() {
        return None;
    }
    // Single-account token file (e.g. `{ "access_token": "...", "refresh_token": "..." }`).
    if obj.contains_key("access_token")
        || obj.contains_key("refresh_token")
        || obj.contains_key("token")
        || obj.contains_key("api_key")
    {
        let has_oauth = obj.contains_key("access_token") || obj.contains_key("refresh_token");
        return Some((Vec::new(), has_oauth));
    }
    let mut providers = Vec::new();
    let mut has_oauth = false;
    for (key, entry) in obj {
        if let Some(sub) = entry.as_object() {
            let entry_type = sub.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if entry_type.eq_ignore_ascii_case("oauth")
                || sub.contains_key("access_token")
                || sub.contains_key("refresh")
            {
                has_oauth = true;
            }
            if !sub.is_empty() {
                providers.push(key.clone());
            }
        } else if entry.as_str().is_some_and(|s| !s.trim().is_empty()) {
            providers.push(key.clone());
        }
    }
    providers.sort();
    if providers.is_empty() {
        None
    } else {
        Some((providers, has_oauth))
    }
}

fn appdata_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("APPDATA").map(std::path::PathBuf::from)
}

/// Checks Muse CLI credentials (`~/.config/muse/auth.json`, `~/.muse/auth.json`, or `META_API_KEY`).
pub fn muse_auth_status_sync() -> ProviderAccountStatus {
    let home = crate::pty::home_dir();
    let mut candidates = vec![
        home.join(".config").join("muse").join("auth.json"),
        home.join(".muse").join("auth.json"),
        home.join(".local/share/muse/auth.json"),
    ];
    if let Some(roaming) = appdata_dir() {
        candidates.push(roaming.join("muse").join("auth.json"));
    }
    for path in candidates {
        if let Ok(bytes) = std::fs::read(&path) {
            if let Some((_, has_oauth)) = parse_auth_store_json(&bytes) {
                return ProviderAccountStatus {
                    signed_in: true,
                    method: Some(if has_oauth { "oauth" } else { "file" }.into()),
                    detail: Some(if has_oauth {
                        "Meta OAuth".into()
                    } else {
                        "Signed in".into()
                    }),
                };
            }
        }
    }
    if std::env::var("META_API_KEY").is_ok_and(|k| !k.trim().is_empty()) {
        return ProviderAccountStatus {
            signed_in: true,
            method: Some("env".into()),
            detail: Some("META_API_KEY".into()),
        };
    }
    ProviderAccountStatus::default()
}

pub fn muse_auth_logout_sync() -> Result<ProviderAccountStatus, String> {
    let path = crate::providers::Provider::Muse
        .resolve()
        .ok_or("Install the Muse CLI first.")?;
    let mut cmd = hidden_command(&path);
    cmd.arg("logout");
    let child = cmd
        .spawn()
        .map_err(|_| "Could not run Muse sign-out.".to_string())?;
    let output = wait_for_output(child, Duration::from_secs(6))
        .ok_or_else(|| "Timed out signing out of Muse.".to_string())?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if err.is_empty() {
            "Could not sign out of Muse.".to_string()
        } else {
            err
        });
    }
    crate::provider_models::invalidate(crate::providers::Provider::Muse);
    Ok(muse_auth_status_sync())
}

/// Checks OpenCode credentials (`auth.json`, `opencode.db`, SubQ bridge key, or API env vars).
pub fn opencode_auth_status_sync() -> ProviderAccountStatus {
    let home = crate::pty::home_dir();
    let mut connected: Vec<String> = Vec::new();
    let mut has_oauth = false;

    for path in [
        home.join(".local/share/opencode/auth.json"),
        home.join(".config/opencode/auth.json"),
    ] {
        if let Ok(bytes) = std::fs::read(&path) {
            if let Some((providers, oauth)) = parse_auth_store_json(&bytes) {
                has_oauth |= oauth;
                for name in providers {
                    if !connected.contains(&name) {
                        connected.push(name);
                    }
                }
            }
        }
    }
    if crate::subq::effective_key().is_some() && !connected.iter().any(|p| p == "subq") {
        connected.push("subq".into());
    }
    if !connected.is_empty() {
        let detail = if connected.len() <= 3 {
            connected.join(", ")
        } else {
            format!(
                "{}, {} +{} more",
                connected[0],
                connected[1],
                connected.len() - 2
            )
        };
        return ProviderAccountStatus {
            signed_in: true,
            method: Some(if has_oauth { "oauth" } else { "api_key" }.into()),
            detail: Some(detail),
        };
    }
    if std::fs::metadata(home.join(".local/share/opencode/opencode.db"))
        .is_ok_and(|m| m.is_file() && m.len() > 0)
    {
        return ProviderAccountStatus {
            signed_in: true,
            method: Some("file".into()),
            detail: Some("opencode.db".into()),
        };
    }
    for var in ["OPENAI_API_KEY", "ANTHROPIC_API_KEY", "OPENROUTER_API_KEY"] {
        if std::env::var(var).is_ok_and(|k| !k.trim().is_empty()) {
            return ProviderAccountStatus {
                signed_in: true,
                method: Some("env".into()),
                detail: Some(var.into()),
            };
        }
    }
    ProviderAccountStatus::default()
}

/// Checks Xiaomi MiMo Code CLI credentials (`auth.json` or `MIMO_API_KEY`).
pub fn mimo_auth_status_sync() -> ProviderAccountStatus {
    let home = crate::pty::home_dir();
    let mut candidates = vec![
        home.join(".local/share/mimocode/auth.json"),
        home.join(".config/mimocode/auth.json"),
    ];
    if let Some(roaming) = appdata_dir() {
        candidates.push(roaming.join("mimocode").join("auth.json"));
    }
    for path in candidates {
        if let Ok(bytes) = std::fs::read(&path) {
            if let Some((providers, has_oauth)) = parse_auth_store_json(&bytes) {
                let detail = if providers.is_empty() {
                    if has_oauth {
                        "MiMo OAuth".into()
                    } else {
                        "Signed in".into()
                    }
                } else if providers.len() <= 2 {
                    providers.join(", ")
                } else {
                    format!("{} +{} more", providers[0], providers.len() - 1)
                };
                return ProviderAccountStatus {
                    signed_in: true,
                    method: Some(if has_oauth { "oauth" } else { "file" }.into()),
                    detail: Some(detail),
                };
            }
        }
    }
    if std::env::var("MIMO_API_KEY").is_ok_and(|k| !k.trim().is_empty()) {
        return ProviderAccountStatus {
            signed_in: true,
            method: Some("env".into()),
            detail: Some("MIMO_API_KEY".into()),
        };
    }
    ProviderAccountStatus::default()
}

pub fn mimo_auth_logout_sync() -> Result<ProviderAccountStatus, String> {
    let path = crate::providers::Provider::MiMo
        .resolve()
        .ok_or("Install the MiMo CLI first.")?;
    let mut cmd = hidden_command(&path);
    cmd.args(["auth", "logout"]);
    let child = cmd
        .spawn()
        .map_err(|_| "Could not run MiMo sign-out.".to_string())?;
    let output = wait_for_output(child, Duration::from_secs(6))
        .ok_or_else(|| "Timed out signing out of MiMo.".to_string())?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if err.is_empty() {
            "Could not sign out of MiMo.".to_string()
        } else {
            err
        });
    }
    crate::provider_models::invalidate(crate::providers::Provider::MiMo);
    Ok(mimo_auth_status_sync())
}

fn claude_authorization_url(screen: &str) -> Option<String> {
    let start = screen
        .find("https://claude.com/cai/oauth/authorize")
        .or_else(|| screen.find("https://platform.claude.com/oauth/authorize"))?;
    // Stop at blank lines or instructions after the wrapped authorize URL.
    let url: String = screen[start..]
        .lines()
        .map(str::trim)
        .take_while(|line| !line.is_empty() && line.bytes().all(|b| b.is_ascii_graphic()))
        .collect();
    let parsed = tauri::Url::parse(&url).ok()?;
    let valid_host = matches!(
        (parsed.host_str(), parsed.path()),
        (Some("claude.com"), p) if p.starts_with("/cai/oauth/authorize")
    ) || matches!(
        (parsed.host_str(), parsed.path()),
        (Some("platform.claude.com"), p) if p.starts_with("/oauth/authorize")
    );
    (parsed.scheme() == "https"
        && valid_host
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.query_pairs().any(|(key, _)| key == "state")
        && parsed.query_pairs().any(|(key, _)| key == "code_challenge"))
    .then_some(url)
}

fn claude_login_error(screen: &str) -> bool {
    let text = screen.to_ascii_lowercase();
    [
        "login failed:",
        "oauth error",
        "authentication failed",
        "invalid_grant",
        "request failed with status code",
        "failed to exchange",
    ]
    .iter()
    .any(|needle| text.contains(needle))
}

#[tauri::command]
pub async fn claude_auth_status() -> Result<ClaudeAuthStatus, String> {
    let path = crate::providers::Provider::Claude
        .resolve()
        .ok_or("Install the Claude CLI first.")?;
    tauri::async_runtime::spawn_blocking(move || read_claude_auth_status(&path))
        .await
        .map_err(|_| "Could not check Claude sign-in status.".to_string())?
}

#[tauri::command]
pub async fn claude_auth_logout() -> Result<ClaudeAuthStatus, String> {
    let path = crate::providers::Provider::Claude
        .resolve()
        .ok_or("Install the Claude CLI first.")?;
    tauri::async_runtime::spawn_blocking(move || {
        let mut cmd = hidden_command(&path);
        cmd.args(["auth", "logout"]);
        let child = cmd
            .spawn()
            .map_err(|_| "Could not run Claude sign-out.".to_string())?;
        let output = wait_for_output(child, Duration::from_secs(6))
            .ok_or_else(|| "Timed out signing out of Claude.".to_string())?;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(if err.is_empty() {
                "Could not sign out of Claude.".to_string()
            } else {
                err
            });
        }
        crate::provider_models::invalidate(crate::providers::Provider::Claude);
        read_claude_auth_status(&path)
    })
    .await
    .map_err(|_| "Could not sign out of Claude.".to_string())?
}

#[tauri::command]
pub fn claude_login_start(
    app: tauri::AppHandle,
    state: State<AuthState>,
    id: String,
    mode: Option<String>,
) -> Result<(), String> {
    uuid::Uuid::parse_str(&id).map_err(|_| "Invalid sign-in session.")?;
    let flag = match mode.as_deref() {
        None | Some("claudeai") => "--claudeai",
        Some("console") => "--console",
        Some(_) => return Err("Unsupported Claude sign-in mode.".into()),
    };
    let path = crate::providers::Provider::Claude
        .resolve()
        .ok_or("Install the Claude CLI first.")?;
    let workspace = app
        .path()
        .app_local_data_dir()
        .map_err(|_| "Could not open app data.")?
        .join("sign-in");
    std::fs::create_dir_all(&workspace).map_err(|_| "Could not prepare sign-in.")?;
    let pair = native_pty_system()
        .openpty(PtySize {
            rows: 60,
            cols: 200,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|_| "Could not start sign-in terminal.")?;
    let mut cmd =
        crate::pty::build_command_with_args(&path, &["auth".into(), "login".into(), flag.into()]);
    cmd.cwd(&workspace);
    // Claude Code opens the browser and completes sign-in through its own
    // local callback. Anthropic's terms do not allow third-party apps to
    // collect or relay Claude credentials, so Velum never asks for the code;
    // it only watches for the CLI to finish.
    cmd.env("TERM", "xterm-256color");
    let writer = pair
        .master
        .take_writer()
        .map_err(|_| "Could not attach sign-in input.")?;
    let mut reader = pair
        .master
        .try_clone_reader()
        .map_err(|_| "Could not read sign-in progress.")?;
    let mut guard = state
        .0
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(previous) = guard.take() {
        previous.finish("cancelled", "Sign-in restarted.");
    }
    let child = pair
        .slave
        .spawn_command(cmd)
        .map_err(|_| "Could not launch Claude sign-in.")?;
    let session = Arc::new(Session {
        id,
        snapshot: Mutex::new(Snapshot {
            phase: "starting",
            url: None,
            device_code: None,
            message: "Preparing Claude sign-in…",
        }),
        writer: Mutex::new(writer),
        child: Mutex::new(Some(child)),
        _master: Mutex::new(pair.master),
    });
    *guard = Some(session.clone());
    drop(guard);
    let reading = session.clone();
    std::thread::spawn(move || {
        let mut parser = vt100::Parser::new_with_callbacks(60, 200, 0, TerminalReplies::default());
        let mut buf = [0; 8192];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 || !reading.active() {
                break;
            }
            parser.process(&buf[..n]);
            let replies = std::mem::take(&mut parser.callbacks_mut().0);
            if !replies.is_empty() && reading.write(&replies).is_err() {
                break;
            }
            let screen = parser.screen().contents();
            if claude_login_error(&screen) {
                reading.finish(
                    "error",
                    "Claude could not accept that sign-in. Start again for a fresh code, and check your connection if it keeps failing.",
                );
                break;
            }
            if claude_authorization_url(&screen).is_some()
                || screen.to_ascii_lowercase().contains("browser")
            {
                let mut state = reading
                    .snapshot
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if state.phase == "starting" {
                    // The printed link is the manual fallback that ends in a
                    // code to paste; it is not offered here.
                    *state = Snapshot {
                        phase: "browser",
                        url: None,
                        device_code: None,
                        message: "Claude Code opened your browser. Approve the sign-in there; this window updates when Claude Code finishes.",
                    };
                }
            }
        }
        if reading.active() {
            for _ in 0..20 {
                if let Some(ok) = reading.child_success() {
                    if ok {
                        crate::provider_models::invalidate(crate::providers::Provider::Claude);
                        reading.finish("complete", "Claude is connected.");
                    } else {
                        reading.finish(
                            "error",
                            "Claude Code could not complete sign-in. Start again, or run `claude auth login` in the Terminal view.",
                        );
                    }
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            reading.finish(
                "error",
                "The sign-in process closed. Start again, or run `claude auth login` in the Terminal view.",
            );
        }
    });
    std::thread::spawn(move || {
        let started = Instant::now();
        loop {
            if !session.active() {
                break;
            }
            if let Some(ok) = session.child_success() {
                if ok {
                    crate::provider_models::invalidate(crate::providers::Provider::Claude);
                    session.finish("complete", "Claude is connected.");
                } else {
                    session.finish(
                        "error",
                        "Claude Code could not complete sign-in. Start again, or run `claude auth login` in the Terminal view.",
                    );
                }
                break;
            }
            let phase = session
                .snapshot
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .phase;
            if phase == "starting" && started.elapsed() > Duration::from_secs(30) {
                session.finish(
                    "error",
                    "Claude Code did not start its sign-in in time. Start again, or run `claude auth login` in the Terminal view.",
                );
                break;
            }
            if started.elapsed() > Duration::from_secs(600) {
                session.finish(
                    "error",
                    "This sign-in expired before Claude Code finished. Start again when you're ready.",
                );
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    });
    Ok(())
}

#[tauri::command]
pub fn claude_login_status(state: State<AuthState>, id: String) -> Result<Snapshot, String> {
    Ok(state
        .session(&id)?
        .snapshot
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone())
}

#[tauri::command]
pub fn claude_login_cancel(state: State<AuthState>, id: String) {
    antigravity_login_cancel(state, id);
}

fn host_matches_allowlist(host: &str, allowed: &[&str]) -> bool {
    let host = host.to_ascii_lowercase();
    allowed.iter().any(|&domain| {
        let domain = domain.to_ascii_lowercase();
        host == domain || host.ends_with(&format!(".{domain}"))
    })
}

/// Extracts the first `https://` OAuth URL from a `vt100` terminal screen whose
/// host matches `allowed_hosts`, stitching wrapped lines and rejecting userinfo.
fn extract_allowed_https_url(screen: &str, allowed_hosts: &[&str]) -> Option<String> {
    let mut offset = 0;
    while let Some(rel) = screen[offset..].find("https://") {
        let start = offset + rel;
        let rest = &screen[start..];
        let mut raw = String::new();
        for (ix, line) in rest.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                break;
            }
            if ix == 0 {
                let first_tok = trimmed.split_whitespace().next().unwrap_or("");
                raw.push_str(first_tok);
                // If there was whitespace after the URL on the first line, it did not wrap.
                if trimmed.len() > first_tok.len() {
                    break;
                }
            } else if trimmed.bytes().all(|b| b.is_ascii_graphic()) {
                raw.push_str(trimmed);
            } else {
                break;
            }
        }
        let cleaned =
            raw.trim_end_matches(|c: char| matches!(c, '.' | ',' | ';' | ')' | ']' | '"' | '\''));
        if let Ok(parsed) = tauri::Url::parse(cleaned) {
            if parsed.scheme() == "https"
                && parsed.username().is_empty()
                && parsed.password().is_none()
                && parsed
                    .host_str()
                    .is_some_and(|h| host_matches_allowlist(h, allowed_hosts))
            {
                return Some(cleaned.to_owned());
            }
        }
        offset = start + "https://".len();
    }
    None
}

fn is_device_code_token(token: &str) -> bool {
    let cleaned = token.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-');
    let Some((left, right)) = cleaned.split_once('-') else {
        return false;
    };
    if right.contains('-') {
        return false;
    }
    let valid_part = |s: &str| {
        (4..=5).contains(&s.len())
            && s.bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    };
    valid_part(left)
        && valid_part(right)
        && (left.bytes().any(|b| b.is_ascii_uppercase())
            || right.bytes().any(|b| b.is_ascii_uppercase()))
}

/// Extracts an OAuth one-time device code (e.g. `WDJB-MJHT` or `A1B2-C3D4`)
/// from a `vt100` terminal screen, prioritizing lines near device-code prompts.
fn extract_device_code(screen: &str) -> Option<String> {
    let lines: Vec<&str> = screen.lines().collect();
    let is_hint_line = |line: &str| {
        let lower = line.to_ascii_lowercase();
        lower.contains("code")
            || lower.contains("one-time")
            || lower.contains("device")
            || lower.contains("enter")
            || lower.contains("paste")
    };
    // First pass: check lines mentioning code/device and the line immediately after.
    for (idx, line) in lines.iter().enumerate() {
        let near_hint = is_hint_line(line) || (idx > 0 && is_hint_line(lines[idx - 1]));
        if !near_hint {
            continue;
        }
        for tok in line.split_whitespace() {
            if is_device_code_token(tok) {
                return Some(
                    tok.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-')
                        .to_owned(),
                );
            }
        }
    }
    // Second pass: standalone code token on its own line.
    for line in &lines {
        let trimmed = line.trim();
        if is_device_code_token(trimmed) {
            return Some(
                trimmed
                    .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-')
                    .to_owned(),
            );
        }
    }
    None
}

fn generic_oauth_error(screen: &str) -> bool {
    let text = screen.to_ascii_lowercase();
    [
        "login failed",
        "oauth error",
        "authentication failed",
        "invalid_grant",
        "access_denied",
        "device code expired",
        "failed to authenticate",
    ]
    .iter()
    .any(|needle| text.contains(needle))
}

struct CliOAuthConfig {
    binary: std::path::PathBuf,
    args: Vec<String>,
    allowed_hosts: &'static [&'static str],
    auto_enter_prompt: Option<&'static str>,
    invalidate_provider: Option<crate::providers::Provider>,
    starting_msg: &'static str,
    browser_msg: &'static str,
    device_msg: &'static str,
    complete_msg: &'static str,
    failed_msg: &'static str,
    timeout_msg: &'static str,
}

fn start_cli_oauth(
    app: &tauri::AppHandle,
    state: State<AuthState>,
    id: String,
    cfg: CliOAuthConfig,
) -> Result<(), String> {
    uuid::Uuid::parse_str(&id).map_err(|_| "Invalid sign-in session.")?;
    let workspace = app
        .path()
        .app_local_data_dir()
        .map_err(|_| "Could not open app data.")?
        .join("sign-in");
    std::fs::create_dir_all(&workspace).map_err(|_| "Could not prepare sign-in.")?;
    let pair = native_pty_system()
        .openpty(PtySize {
            rows: 60,
            cols: 200,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|_| "Could not start sign-in terminal.")?;
    let mut cmd = crate::pty::build_command_with_args(&cfg.binary, &cfg.args);
    cmd.cwd(&workspace);
    cmd.env("TERM", "xterm-256color");

    let writer = pair
        .master
        .take_writer()
        .map_err(|_| "Could not attach sign-in input.")?;
    let mut reader = pair
        .master
        .try_clone_reader()
        .map_err(|_| "Could not read sign-in progress.")?;
    let mut guard = state
        .0
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(previous) = guard.take() {
        previous.finish("cancelled", "Sign-in restarted.");
    }
    let child = pair
        .slave
        .spawn_command(cmd)
        .map_err(|_| "Could not launch OAuth sign-in process.")?;
    let session = Arc::new(Session {
        id,
        snapshot: Mutex::new(Snapshot {
            phase: "starting",
            url: None,
            device_code: None,
            message: cfg.starting_msg,
        }),
        writer: Mutex::new(writer),
        child: Mutex::new(Some(child)),
        _master: Mutex::new(pair.master),
    });
    *guard = Some(session.clone());
    drop(guard);

    let reading = session.clone();
    let allowed_hosts = cfg.allowed_hosts;
    let auto_enter_prompt = cfg.auto_enter_prompt;
    let invalidate_provider = cfg.invalidate_provider;
    let browser_msg = cfg.browser_msg;
    let device_msg = cfg.device_msg;
    let complete_msg = cfg.complete_msg;
    let failed_msg = cfg.failed_msg;
    std::thread::spawn(move || {
        let mut parser = vt100::Parser::new_with_callbacks(60, 200, 0, TerminalReplies::default());
        let mut buf = [0; 8192];
        let mut pressed_enter = false;
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 || !reading.active() {
                break;
            }
            parser.process(&buf[..n]);
            let replies = std::mem::take(&mut parser.callbacks_mut().0);
            if !replies.is_empty() && reading.write(&replies).is_err() {
                break;
            }
            let screen = parser.screen().contents();
            if generic_oauth_error(&screen) {
                reading.finish("error", failed_msg);
                break;
            }
            if !pressed_enter {
                if let Some(prompt) = auto_enter_prompt {
                    if screen.to_ascii_lowercase().contains(prompt) {
                        pressed_enter = true;
                        let _ = reading.write("\r");
                    }
                }
            }
            let url = extract_allowed_https_url(&screen, allowed_hosts);
            let device_code = extract_device_code(&screen);
            let lower = screen.to_ascii_lowercase();
            let mentions_browser =
                lower.contains("browser") || lower.contains("open") || lower.contains("visit");

            if url.is_some() || device_code.is_some() || mentions_browser {
                let mut state = reading
                    .snapshot
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if is_active_phase(state.phase) {
                    if let Some(found_url) = url {
                        state.url = Some(found_url);
                    }
                    if let Some(code) = device_code {
                        state.device_code = Some(code);
                        state.phase = "device";
                        state.message = device_msg;
                    } else if state.phase == "starting" {
                        state.phase = "browser";
                        state.message = browser_msg;
                    }
                }
            }
        }
        if reading.active() {
            for _ in 0..20 {
                if let Some(ok) = reading.child_success() {
                    if ok {
                        if let Some(prov) = invalidate_provider {
                            crate::provider_models::invalidate(prov);
                        }
                        reading.finish("complete", complete_msg);
                    } else {
                        reading.finish("error", failed_msg);
                    }
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            reading.finish("error", failed_msg);
        }
    });

    let timeout_msg = cfg.timeout_msg;
    std::thread::spawn(move || {
        let started = Instant::now();
        loop {
            if !session.active() {
                break;
            }
            if let Some(ok) = session.child_success() {
                if ok {
                    if let Some(prov) = invalidate_provider {
                        crate::provider_models::invalidate(prov);
                    }
                    session.finish("complete", complete_msg);
                } else {
                    session.finish("error", failed_msg);
                }
                break;
            }
            if started.elapsed() > Duration::from_secs(600) {
                session.finish("error", timeout_msg);
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    });
    Ok(())
}

pub fn codex_login_start(
    app: &tauri::AppHandle,
    state: State<AuthState>,
    id: String,
    mode: Option<&str>,
) -> Result<(), String> {
    let path = crate::providers::Provider::Codex
        .resolve()
        .ok_or("Install the Codex CLI first.")?;
    let args = match mode {
        None | Some("browser") => vec!["login".into()],
        Some("device") => vec!["login".into(), "--device-auth".into()],
        Some(_) => return Err("Unsupported Codex sign-in mode.".into()),
    };
    start_cli_oauth(
        app,
        state,
        id,
        CliOAuthConfig {
            binary: path,
            args,
            allowed_hosts: &["auth.openai.com", "chatgpt.com"],
            auto_enter_prompt: None,
            invalidate_provider: Some(crate::providers::Provider::Codex),
            starting_msg: "Launching OpenAI Codex OAuth…",
            browser_msg: "Approve ChatGPT sign-in in your browser; Velum updates automatically when Codex finishes.",
            device_msg: "Copy the one-time code below, open the OpenAI link, and approve Codex.",
            complete_msg: "Codex is connected.",
            failed_msg: "Codex could not complete sign-in. Try again, or use `codex login` in the terminal.",
            timeout_msg: "Codex sign-in expired before completing. Start again when ready.",
        },
    )
}

pub fn muse_login_start(
    app: &tauri::AppHandle,
    state: State<AuthState>,
    id: String,
) -> Result<(), String> {
    let path = crate::providers::Provider::Muse
        .resolve()
        .ok_or("Install the Muse CLI first.")?;
    start_cli_oauth(
        app,
        state,
        id,
        CliOAuthConfig {
            binary: path,
            args: vec!["login".into()],
            allowed_hosts: &[
                "meta.com",
                "meta.ai",
                "facebook.com",
                "fb.com",
                "internalfb.com",
                "auth0.com",
                "accounts.google.com",
                "github.com",
            ],
            auto_enter_prompt: None,
            invalidate_provider: Some(crate::providers::Provider::Muse),
            starting_msg: "Launching Muse OAuth sign-in…",
            browser_msg: "Approve Muse sign-in in your browser; Velum updates automatically when it finishes.",
            device_msg: "Copy the one-time code below and approve Muse sign-in in your browser.",
            complete_msg: "Muse is connected.",
            failed_msg: "Muse could not complete sign-in. Try again, or use `muse login` in the terminal.",
            timeout_msg: "Muse sign-in expired before completing. Start again when ready.",
        },
    )
}

pub fn mimo_login_start(
    app: &tauri::AppHandle,
    state: State<AuthState>,
    id: String,
) -> Result<(), String> {
    let path = crate::providers::Provider::MiMo
        .resolve()
        .ok_or("Install the MiMo CLI first.")?;
    start_cli_oauth(
        app,
        state,
        id,
        CliOAuthConfig {
            binary: path,
            args: vec!["auth".into(), "login".into()],
            allowed_hosts: &[
                "xiaomi.com",
                "xiaomimimo.com",
                "mi.com",
                "auth.openai.com",
                "accounts.google.com",
                "github.com",
            ],
            auto_enter_prompt: None,
            invalidate_provider: Some(crate::providers::Provider::MiMo),
            starting_msg: "Launching MiMo OAuth sign-in…",
            browser_msg: "Approve MiMo sign-in in your browser; Velum updates automatically when it finishes.",
            device_msg: "Copy the one-time code below and approve MiMo sign-in in your browser.",
            complete_msg: "MiMo is connected.",
            failed_msg: "MiMo could not complete sign-in. Try again, or use `mimo auth login` in the terminal.",
            timeout_msg: "MiMo sign-in expired before completing. Start again when ready.",
        },
    )
}

pub fn github_oauth_start(
    app: &tauri::AppHandle,
    state: State<AuthState>,
    id: String,
) -> Result<(), String> {
    let path = crate::github::resolve_gh_cli().ok_or("Install the GitHub CLI (`gh`) first.")?;
    start_cli_oauth(
        app,
        state,
        id,
        CliOAuthConfig {
            binary: path,
            args: vec![
                "auth".into(),
                "login".into(),
                "--web".into(),
                "--hostname".into(),
                "github.com".into(),
                "--git-protocol".into(),
                "https".into(),
            ],
            allowed_hosts: &["github.com"],
            auto_enter_prompt: Some("press enter to open"),
            invalidate_provider: None,
            starting_msg: "Starting GitHub OAuth device flow…",
            browser_msg: "Approve GitHub sign-in in your browser; Velum updates automatically when `gh` finishes.",
            device_msg: "Copy the one-time code below, paste it on github.com/login/device, and authorize.",
            complete_msg: "GitHub is connected via OAuth.",
            failed_msg: "GitHub OAuth could not complete. Try again or save a Personal Access Token instead.",
            timeout_msg: "GitHub OAuth expired before completing. Start again when ready.",
        },
    )
}

pub fn oauth_login_status(state: State<AuthState>, id: String) -> Result<Snapshot, String> {
    antigravity_login_status(state, id)
}

pub fn oauth_login_cancel(state: State<AuthState>, id: String) {
    antigravity_login_cancel(state, id);
}

pub async fn providers_auth_overview() -> serde_json::Value {
    tauri::async_runtime::spawn_blocking(|| {
        use crate::providers::Provider;
        let claude_path = Provider::Claude.resolve();
        let claude_status = claude_path
            .as_deref()
            .and_then(|p| read_claude_auth_status(p).ok());
        serde_json::json!({
            "claude": {
                "installed": claude_path.is_some(),
                "status": claude_status,
            },
            "antigravity": {
                "installed": Provider::Antigravity.resolve().is_some(),
            },
            "codex": {
                "installed": Provider::Codex.resolve().is_some(),
            },
            "bonsai": {
                "installed": Provider::Bonsai.resolve().is_some(),
            },
            "muse": {
                "installed": Provider::Muse.resolve().is_some(),
            },
            "opencode": {
                "installed": Provider::OpenCode.resolve().is_some(),
            },
            "mimo": {
                "installed": Provider::MiMo.resolve().is_some(),
            },
        })
    })
    .await
    .unwrap_or_else(|_| serde_json::json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn responds_to_split_console_cursor_queries() {
        let mut parser = vt100::Parser::new_with_callbacks(60, 160, 0, TerminalReplies::default());
        parser.process(b"\x1b[6");
        parser.process(b"n");
        assert_eq!(parser.callbacks().0, "\x1b[1;1R");
    }
    #[test]
    fn wrapped_oauth_url_excludes_terminal_instructions() {
        let text = "Open URL:\n https://accounts.google.com/o/oauth2/auth?state=abc&\n code_challenge=def\n ─────\n authorization code...";
        assert_eq!(
            authorization_url(text).unwrap(),
            "https://accounts.google.com/o/oauth2/auth?state=abc&code_challenge=def"
        );
        assert!(
            authorization_url("https://accounts.google.com/evil@other.example/?state=x").is_none()
        );
    }
    #[test]
    fn only_one_code_can_be_pasted() {
        assert!(valid_code("4/example-code_123"));
        for code in [
            "",
            "https://example.com",
            "code\r/logout",
            "code\x1b[2J",
            "code with spaces",
        ] {
            assert!(!valid_code(code));
        }
    }
    #[test]
    fn redraw_removes_old_prompt_and_keeps_error_detection() {
        let mut parser = vt100::Parser::new(60, 160, 0);
        parser.process(b"Select login method:\r\n> 1. Google OAuth");
        parser.process(b"\x1b[2J\x1b[HGot an error: token exchange failed: invalid_grant");
        let text = parser.screen().contents();
        assert!(login_error(&text));
        assert!(!text.contains("Select login method:"));
    }
    #[test]
    fn wrapped_claude_oauth_url_is_recognized_without_collecting_codes() {
        let screen = "If the browser didn't open, visit:\n https://claude.com/cai/oauth/authorize?code=true&client_id=abc&\n code_challenge=xyz&state=st1\n\nPaste code here if prompted >";
        assert_eq!(
            claude_authorization_url(screen).unwrap(),
            "https://claude.com/cai/oauth/authorize?code=true&client_id=abc&code_challenge=xyz&state=st1"
        );
        let console_screen = "https://platform.claude.com/oauth/authorize?code=true&code_challenge=c&state=s\nPaste code here if prompted >";
        assert_eq!(
            claude_authorization_url(console_screen).unwrap(),
            "https://platform.claude.com/oauth/authorize?code=true&code_challenge=c&state=s"
        );
        assert!(claude_authorization_url(
            "https://evil.example/cai/oauth/authorize?state=s&code_challenge=c"
        )
        .is_none());
        assert!(claude_login_error(
            "Login failed: Request failed with status code 400"
        ));
    }
    #[test]
    fn browser_phase_stays_active_until_claude_finishes() {
        assert!(is_active_phase("starting"));
        assert!(is_active_phase("browser"));
        assert!(is_active_phase("device"));
        assert!(is_active_phase("code"));
        assert!(is_active_phase("verifying"));
        assert!(!is_active_phase("complete"));
        assert!(!is_active_phase("error"));
        assert!(!is_active_phase("cancelled"));
    }

    #[test]
    fn parses_codex_login_status_variants() {
        let chatgpt = parse_codex_login_status("Logged in using ChatGPT\n", true);
        assert!(chatgpt.logged_in);
        assert_eq!(chatgpt.method.as_deref(), Some("chatgpt"));

        let api = parse_codex_login_status("Logged in using an API key - sk-proj-1234\n", true);
        assert!(api.logged_in);
        assert_eq!(api.method.as_deref(), Some("api_key"));

        let out = parse_codex_login_status("Not logged in\n", false);
        assert!(!out.logged_in);
    }

    #[test]
    fn parses_auth_store_json_providers_and_oauth_flag() {
        let opencode =
            br#"{"anthropic":{"type":"oauth","refresh":"r1"},"openai":{"type":"api","key":"k1"}}"#;
        let (providers, has_oauth) = parse_auth_store_json(opencode).unwrap();
        assert_eq!(providers, vec!["anthropic", "openai"]);
        assert!(has_oauth);

        let api_only = br#"{"openrouter":{"type":"api","key":"sk-or-1"}}"#;
        let (providers, has_oauth) = parse_auth_store_json(api_only).unwrap();
        assert_eq!(providers, vec!["openrouter"]);
        assert!(!has_oauth);

        let empty = b"{}";
        assert!(parse_auth_store_json(empty).is_none());
    }

    #[test]
    fn extracts_allowlisted_oauth_urls_and_rejects_spoofed_hosts() {
        let codex_screen = "Open this link in your browser:\n  https://auth.openai.com/codex/device?user_code=\n  ABCD-1234\n\nEnter code: ABCD-1234";
        assert_eq!(
            extract_allowed_https_url(codex_screen, &["auth.openai.com", "chatgpt.com"]).unwrap(),
            "https://auth.openai.com/codex/device?user_code=ABCD-1234"
        );
        let gh_screen = "! First copy your one-time code: WDJB-MJHT\nPress Enter to open https://github.com/login/device in your browser...";
        assert_eq!(
            extract_allowed_https_url(gh_screen, &["github.com"]).unwrap(),
            "https://github.com/login/device"
        );
        // Rejects spoofed suffix / userinfo injection.
        assert!(extract_allowed_https_url(
            "https://auth.openai.com.evil.example/login",
            &["auth.openai.com"]
        )
        .is_none());
        assert!(
            extract_allowed_https_url("https://user@github.com/login/device", &["github.com"])
                .is_none()
        );
    }

    #[test]
    fn extracts_oauth_device_codes_without_matching_dates() {
        let gh_screen = "! First copy your one-time code: WDJB-MJHT\nPress Enter to open https://github.com/login/device in your browser...";
        assert_eq!(extract_device_code(gh_screen).as_deref(), Some("WDJB-MJHT"));

        let codex_screen = "1. Open https://auth.openai.com/codex/device\n2. Enter this one-time code:\n   A9K2-7LMN\n";
        assert_eq!(
            extract_device_code(codex_screen).as_deref(),
            Some("A9K2-7LMN")
        );

        let date_only = "Release built on 2026-1210 without any auth code.";
        assert_eq!(extract_device_code(date_only), None);
    }
}
