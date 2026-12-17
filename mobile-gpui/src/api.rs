//! Pure-Rust HTTP client for VelumCode 2.0 Remote API (LAN, Tailscale, Tunnel, USB).
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Clone, Debug, Default)]
pub struct Client {
    pub base_url: String,
    pub token: String,
}

#[derive(Clone, Debug, Default)]
pub struct MeInfo {
    pub computer: String,
    pub device: String,
    pub control: bool,
    pub tailscale_url: Option<String>,
    pub usb_url: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct UsbBootstrapInfo {
    pub computer: String,
    pub usb_url: String,
    pub tailscale_url: Option<String>,
    pub tailscale_ready: bool,
    pub tailscale_connected: bool,
    pub tailscale_message: String,
}

#[derive(Clone, Debug, Default)]
pub struct UsbPairBootstrap {
    pub computer: String,
    pub usb_url: String,
    pub tailscale_url: Option<String>,
    pub invitation: String,
    pub code: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct SessionSummary {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub workspace: String,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub running: bool,
    #[serde(default)]
    pub count: usize,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ProjectItem {
    pub path: String,
    pub name: String,
    #[serde(default)]
    pub is_git: bool,
    #[serde(default)]
    pub active_sessions: usize,
}

#[derive(Clone, Debug)]
pub enum ChatEntry {
    User(String),
    Assistant(String),
    Thinking(String),
    Tool {
        id: String,
        name: String,
        target: String,
        input: String,
        detail: String,
        status: String,
    },
    Notice {
        text: String,
        error: bool,
    },
    Steer(String),
}

#[derive(Clone, Debug, Default)]
pub struct PendingInteraction {
    pub id: String,
    pub title: String,
    pub detail: String,
    pub choices: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default)]
pub struct ReplayData {
    pub entries: Vec<ChatEntry>,
    pub running: bool,
    pub next_seq: u64,
    pub pending: Vec<PendingInteraction>,
    pub activity: Option<String>,
    pub context_pct: Option<u8>,
}

#[derive(Clone, Debug, Default)]
pub struct BeadsRemoteView {
    pub workspace: String,
    pub snapshot: Value,
    pub policy: Value,
    pub convoy: Option<Value>,
    pub waves: Vec<Value>,
}

#[derive(Clone, Debug, Default)]
pub struct GitFileItem {
    pub path: String,
    pub status: String,
    pub staged: bool,
}

#[derive(Clone, Debug, Default)]
pub struct GitStateView {
    pub branch: String,
    pub clean: bool,
    pub staged: Vec<GitFileItem>,
    pub unstaged: Vec<GitFileItem>,
    pub untracked: Vec<GitFileItem>,
}

#[derive(Clone, Debug, Default)]
pub struct DiagnosticItem {
    pub path: String,
    pub line: u32,
    pub severity: String,
    pub message: String,
}

#[derive(Clone, Debug, Default)]
pub struct TerminalView {
    pub running: bool,
    pub output: String,
}

#[derive(Clone, Debug, Default)]
pub struct ModelChoice {
    pub id: String,
    pub label: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct RoutineItem {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub cron: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub run_count: u64,
    #[serde(default)]
    pub notepad: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct MarketItem {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub tagline: String,
    #[serde(default)]
    pub badge: String,
    #[serde(default)]
    pub installed: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelfImproveStats {
    #[serde(default)]
    pub skills_created: u64,
    #[serde(default)]
    pub skills_patched: u64,
    #[serde(default)]
    pub memories_updated: u64,
    #[serde(default)]
    pub reflections_run: u64,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelfImproveEvent {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub summary: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelfImproveView {
    #[serde(default)]
    pub stats: SelfImproveStats,
    #[serde(default)]
    pub events: Vec<SelfImproveEvent>,
    #[serde(default)]
    pub reflecting_sessions: Vec<String>,
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(6))
        .timeout_read(Duration::from_secs(18))
        .timeout_write(Duration::from_secs(12))
        .build()
}

fn percent_encode_query(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn parse_err(err: ureq::Error) -> String {
    match err {
        ureq::Error::Status(code, resp) => {
            let body = resp.into_string().unwrap_or_default();
            if let Ok(v) = serde_json::from_str::<Value>(&body) {
                if let Some(msg) = v["error"].as_str().or_else(|| v["message"].as_str()) {
                    return format!("HTTP {code}: {msg}");
                }
            }
            if body.trim().is_empty() {
                format!("HTTP {code}")
            } else {
                format!(
                    "HTTP {code}: {}",
                    body.chars().take(160).collect::<String>()
                )
            }
        }
        ureq::Error::Transport(t) => format!("Network error: {t}"),
    }
}

impl Client {
    pub fn new(base_url: String, token: String) -> Self {
        Self {
            base_url: crate::storage::normalize_base_url(&base_url),
            token,
        }
    }

    fn get_json(&self, path: &str) -> Result<Value, String> {
        let url = format!("{}{}", self.base_url, path);
        let mut req = agent().get(&url).set("Origin", &self.base_url);
        if !self.token.is_empty() {
            req = req.set("Authorization", &format!("Bearer {}", self.token));
        }
        let resp = req.call().map_err(parse_err)?;
        resp.into_json::<Value>()
            .map_err(|e| format!("Invalid JSON: {e}"))
    }

    fn post_json(&self, path: &str, body: Value) -> Result<Value, String> {
        let url = format!("{}{}", self.base_url, path);
        let mut req = agent()
            .post(&url)
            .set("Origin", &self.base_url)
            .set("X-Muse-Request", "1")
            .set("Content-Type", "application/json");
        if !self.token.is_empty() {
            req = req.set("Authorization", &format!("Bearer {}", self.token));
        }
        let resp = req.send_json(body).map_err(parse_err)?;
        resp.into_json::<Value>()
            .map_err(|e| format!("Invalid JSON: {e}"))
    }

    pub fn me_info(&self) -> Result<MeInfo, String> {
        let v = self.get_json("/api/me")?;
        let computer = v["computer"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Velum Desktop")
            .to_string();
        let device = v["device"]["name"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Mobile")
            .to_string();
        let control = v["device"]["control"].as_bool().unwrap_or(false);
        let tailscale_url = v["tailscale_url"]
            .as_str()
            .map(crate::storage::normalize_base_url)
            .filter(|s| !s.is_empty());
        let usb_url = v["usb_url"]
            .as_str()
            .map(crate::storage::normalize_base_url)
            .filter(|s| !s.is_empty());
        Ok(MeInfo {
            computer,
            device,
            control,
            tailscale_url,
            usb_url,
        })
    }

    /// Fast 1.5s probe over ADB USB loopback (`127.0.0.1:43827`) to detect a plugged-in Desktop.
    pub fn probe_usb_bootstrap() -> Option<UsbBootstrapInfo> {
        let base = crate::storage::DEFAULT_USB_URL;
        let fast_agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_millis(900))
            .timeout_read(Duration::from_millis(1400))
            .build();
        let url = format!("{base}/api/usb/bootstrap");
        let resp = fast_agent.get(&url).set("Origin", base).call().ok()?;
        let v = resp.into_json::<Value>().ok()?;
        let computer = v["computer"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("VelumCode Desktop")
            .to_string();
        let usb_url = v["usb_url"]
            .as_str()
            .map(crate::storage::normalize_base_url)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| base.to_string());
        let tailscale_url = v["tailscale_url"]
            .as_str()
            .map(crate::storage::normalize_base_url)
            .filter(|s| !s.is_empty());
        Some(UsbBootstrapInfo {
            computer,
            usb_url,
            tailscale_ready: v["tailscale_ready"]
                .as_bool()
                .unwrap_or(tailscale_url.is_some()),
            tailscale_connected: v["tailscale_connected"].as_bool().unwrap_or(false),
            tailscale_message: v["tailscale_message"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
            tailscale_url,
        })
    }

    /// Requests a dual USB+Tailscale pairing invitation over the physical USB cable.
    pub fn request_usb_pair() -> Result<UsbPairBootstrap, String> {
        let cli = Client::new(crate::storage::DEFAULT_USB_URL.to_string(), String::new());
        let v = cli.post_json("/api/usb/request-pair", json!({}))?;
        let invitation = v["invitation"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "Desktop did not return a pairing invitation.".to_string())?
            .to_string();
        let usb_url = v["usb_url"]
            .as_str()
            .map(crate::storage::normalize_base_url)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| crate::storage::DEFAULT_USB_URL.to_string());
        let tailscale_url = v["tailscale_url"]
            .as_str()
            .map(crate::storage::normalize_base_url)
            .filter(|s| !s.is_empty());
        Ok(UsbPairBootstrap {
            computer: v["computer"]
                .as_str()
                .unwrap_or("VelumCode Desktop")
                .to_string(),
            usb_url,
            tailscale_url,
            invitation,
            code: v["code"].as_str().unwrap_or_default().to_string(),
        })
    }

    pub fn me(&self) -> Result<(String, String), String> {
        let info = self.me_info()?;
        Ok((info.computer, info.device))
    }

    pub fn pair_claim(
        &self,
        invitation: &str,
        claim_id: &str,
        name: &str,
    ) -> Result<Value, String> {
        self.post_json(
            "/api/pair/claim",
            json!({
                "invitation": invitation,
                "claim": claim_id,
                "name": name,
            }),
        )
    }

    /// Returns `Ok(Some((token, device)))` once desktop approves, or `Ok(None)` while still pending.
    pub fn pair_finish(&self, claim_id: &str) -> Result<Option<(String, String)>, String> {
        let v = self.post_json("/api/pair/finish", json!({ "claim": claim_id }))?;
        if v["status"].as_str() == Some("paired") {
            let token = v["token"]
                .as_str()
                .ok_or(
                    "Desktop paired without returning bearer token — update VelumCode 2.0 desktop.",
                )?
                .to_string();
            let device = v["device"]["name"].as_str().unwrap_or("Mobile").to_string();
            return Ok(Some((token, device)));
        }
        Ok(None)
    }

    pub fn sessions(&self) -> Result<Vec<SessionSummary>, String> {
        let v = self.get_json("/api/sessions")?;
        let arr = v["sessions"].as_array().cloned().unwrap_or_default();
        Ok(arr
            .into_iter()
            .filter_map(|item| serde_json::from_value(item).ok())
            .collect())
    }

    pub fn projects(&self) -> Result<Vec<ProjectItem>, String> {
        let v = self.get_json("/api/projects")?;
        let arr = v["recent"].as_array().cloned().unwrap_or_default();
        Ok(arr
            .into_iter()
            .filter_map(|item| serde_json::from_value(item).ok())
            .collect())
    }

    pub fn new_session(&self, workspace: &str, provider: &str) -> Result<String, String> {
        let prov = provider.trim().to_ascii_lowercase();
        let body = if prov.is_empty() {
            json!({ "workspace": workspace })
        } else {
            json!({ "workspace": workspace, "provider": prov })
        };
        let v = self.post_json("/api/sessions/new", body)?;
        v["id"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "Desktop did not return a session ID.".into())
    }

    pub fn replay(&self, session_id: &str) -> Result<ReplayData, String> {
        let v = self.get_json(&format!("/api/sessions/{session_id}?after=0"))?;
        Ok(fold_replay(&v))
    }

    pub fn send(&self, session_id: &str, prompt: &str) -> Result<(), String> {
        self.post_json(
            &format!("/api/sessions/{session_id}/send"),
            json!({ "prompt": prompt }),
        )?;
        Ok(())
    }

    pub fn steer(&self, session_id: &str, message: &str) -> Result<(), String> {
        self.post_json(
            &format!("/api/sessions/{session_id}/steer"),
            json!({ "message": message }),
        )?;
        Ok(())
    }

    pub fn stop(&self, session_id: &str) -> Result<(), String> {
        self.post_json(&format!("/api/sessions/{session_id}/stop"), json!({}))?;
        Ok(())
    }

    pub fn respond_choice(
        &self,
        session_id: &str,
        request_id: &str,
        choice_id: &str,
    ) -> Result<(), String> {
        self.post_json(
            &format!("/api/sessions/{session_id}/respond"),
            json!({
                "request_id": request_id,
                "choice_id": choice_id,
            }),
        )?;
        Ok(())
    }

    pub fn routines(&self) -> Result<(Vec<RoutineItem>, Vec<String>), String> {
        let v = self.get_json("/api/routines")?;
        let items: Vec<RoutineItem> = v["routines"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|r| serde_json::from_value(r).ok())
            .collect();
        let running: Vec<String> = v["running_ids"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|s| s.as_str().map(str::to_owned))
            .collect();
        Ok((items, running))
    }

    pub fn run_routine(&self, id: &str) -> Result<String, String> {
        let v = self.post_json("/api/routines/run", json!({ "id": id }))?;
        Ok(v["message"]
            .as_str()
            .unwrap_or("Routine started.")
            .to_string())
    }

    pub fn stop_routine(&self, id: &str) -> Result<String, String> {
        let v = self.post_json("/api/routines/stop", json!({ "id": id }))?;
        Ok(v["message"]
            .as_str()
            .unwrap_or("Routine stopped.")
            .to_string())
    }

    pub fn market(&self) -> Result<Vec<MarketItem>, String> {
        let v = self.get_json("/api/market")?;
        let items = v["items"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|i| serde_json::from_value(i).ok())
            .collect();
        Ok(items)
    }

    pub fn market_install(&self, item_id: &str, workspace: &str) -> Result<String, String> {
        let v = self.post_json(
            "/api/market/install",
            json!({ "item_id": item_id, "workspace": workspace }),
        )?;
        Ok(v["message"]
            .as_str()
            .unwrap_or("Installed from Velum Market.")
            .to_string())
    }

    pub fn self_improve(&self) -> Result<SelfImproveView, String> {
        let v = self.get_json("/api/self-improve")?;
        serde_json::from_value(v).map_err(|e| format!("Decode error: {e}"))
    }

    pub fn self_improve_reflect(
        &self,
        session_id: &str,
        workspace: &str,
        excerpt: &str,
    ) -> Result<String, String> {
        let v = self.post_json(
            "/api/self-improve/reflect",
            json!({
                "session_id": session_id,
                "workspace": workspace,
                "excerpt": excerpt,
            }),
        )?;
        Ok(v["message"]
            .as_str()
            .unwrap_or("Self-improvement reflection started.")
            .to_string())
    }

    pub fn beads(&self, workspace: Option<&str>) -> Result<BeadsRemoteView, String> {
        let path = match workspace.map(str::trim).filter(|s| !s.is_empty()) {
            Some(ws) => format!("/api/beads?workspace={}", percent_encode_query(ws)),
            None => "/api/beads".to_string(),
        };
        let v = self.get_json(&path)?;
        Ok(parse_beads_view(&v))
    }

    pub fn beads_action(&self, body: Value) -> Result<Value, String> {
        self.post_json("/api/beads/action", body)
    }

    pub fn beads_convoy(&self, body: Value) -> Result<Value, String> {
        self.post_json("/api/beads/convoy", body)
    }

    pub fn git_state(&self, session_id: &str) -> Result<GitStateView, String> {
        let v = self.get_json(&format!("/api/sessions/{session_id}/git/state"))?;
        Ok(parse_git_state(&v))
    }

    pub fn git_diff(&self, session_id: &str, path: &str, staged: bool) -> Result<String, String> {
        // Desktop `GitDiffQuery` uses `#[serde(deny_unknown_fields)]` and accepts only `base` & `path`.
        let base = if staged { "HEAD" } else { "" };
        let v = self.post_json(
            &format!("/api/sessions/{session_id}/git/diff"),
            json!({
                "base": base,
                "path": path,
            }),
        )?;
        Ok(v["diff"].as_str().unwrap_or_default().to_string())
    }

    pub fn git_action(
        &self,
        session_id: &str,
        action: &str,
        path: Option<&str>,
        message: Option<&str>,
    ) -> Result<String, String> {
        // Desktop `GitWorkstationAction` uses `#[serde(tag = "action", deny_unknown_fields)]`.
        let body = match action {
            "stage" => json!({ "action": "stage", "path": path }),
            "unstage" => json!({ "action": "unstage", "path": path }),
            "stage_all" => json!({ "action": "stage_all" }),
            "unstage_all" => json!({ "action": "unstage_all" }),
            "discard" => json!({ "action": "discard", "path": path.unwrap_or_default() }),
            "commit" => json!({ "action": "commit", "message": message.unwrap_or_default() }),
            "checkout" => json!({
                "action": "checkout",
                "branch": message.or(path).unwrap_or_default(),
                "create": false,
            }),
            "pull" => json!({ "action": "pull" }),
            "push" => json!({ "action": "push" }),
            other => {
                let mut map = serde_json::Map::new();
                map.insert("action".into(), json!(other));
                if let Some(p) = path {
                    map.insert("path".into(), json!(p));
                }
                if let Some(m) = message {
                    map.insert("message".into(), json!(m));
                }
                Value::Object(map)
            }
        };
        let v = self.post_json(&format!("/api/sessions/{session_id}/git/action"), body)?;
        let msg = v["output"]
            .as_str()
            .or_else(|| v["output"]["output"].as_str())
            .or_else(|| v["output"]["message"].as_str())
            .or_else(|| v["message"].as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Git action completed.");
        Ok(msg.to_string())
    }

    pub fn terminal_poll(&self, session_id: &str) -> Result<TerminalView, String> {
        let v = self.get_json(&format!("/api/sessions/{session_id}/terminal"))?;
        Ok(parse_terminal_view(&v))
    }

    pub fn terminal_run(&self, session_id: &str, command: &str) -> Result<TerminalView, String> {
        let endpoint = format!("/api/sessions/{session_id}/terminal");
        let cmd = command.trim();
        if cmd.is_empty() {
            let snap = self.terminal_poll(session_id)?;
            if snap.running {
                return Ok(snap);
            }
            let opened = self.post_json(
                &endpoint,
                json!({ "action": "open", "mode": "shell", "cols": 92, "rows": 28 }),
            )?;
            return Ok(parse_terminal_view(&opened));
        }

        let payload = json!({ "action": "write", "data": format!("{cmd}\r\n") });
        if self.post_json(&endpoint, payload.clone()).is_err() {
            // Terminal session is not open yet; open a shell first, then send the command.
            let _ = self.post_json(
                &endpoint,
                json!({ "action": "open", "mode": "shell", "cols": 92, "rows": 28 }),
            )?;
            std::thread::sleep(Duration::from_millis(250));
            self.post_json(&endpoint, payload)?;
        }
        std::thread::sleep(Duration::from_millis(200));
        self.terminal_poll(session_id)
    }

    pub fn diagnostics(&self, session_id: &str) -> Result<Vec<DiagnosticItem>, String> {
        let v = self.get_json(&format!("/api/sessions/{session_id}/diagnostics"))?;
        Ok(parse_diagnostics(&v))
    }

    pub fn provider_models(&self, provider: &str) -> Result<Vec<ModelChoice>, String> {
        let prov = provider.trim().to_ascii_lowercase();
        let v = self.get_json(&format!("/api/providers/{prov}/models"))?;
        Ok(parse_models(&v))
    }

    pub fn configure_session(
        &self,
        session_id: &str,
        model: Option<&str>,
        reasoning: Option<&str>,
    ) -> Result<String, String> {
        // Desktop `RunOptions` uses `#[serde(default, deny_unknown_fields)]` with `model` & `reasoning`.
        let v = self.post_json(
            &format!("/api/sessions/{session_id}/options"),
            json!({
                "model": model.unwrap_or_default(),
                "reasoning": reasoning.unwrap_or_default(),
            }),
        )?;
        Ok(v["message"]
            .as_str()
            .unwrap_or("Session model options updated.")
            .to_string())
    }
}

pub fn parse_beads_view(v: &Value) -> BeadsRemoteView {
    BeadsRemoteView {
        workspace: v["workspace"].as_str().unwrap_or_default().to_string(),
        snapshot: v.get("snapshot").cloned().unwrap_or(Value::Null),
        policy: v.get("policy").cloned().unwrap_or(Value::Null),
        convoy: v.get("convoy").filter(|c| !c.is_null()).cloned(),
        waves: v["waves"].as_array().cloned().unwrap_or_default(),
    }
}

pub fn parse_git_state(v: &Value) -> GitStateView {
    let mut branch = v["current"]
        .as_str()
        .or_else(|| v["branch"].as_str())
        .unwrap_or_default()
        .trim()
        .to_string();
    let mut staged = Vec::new();
    let mut unstaged = Vec::new();
    let mut untracked = Vec::new();

    if let Some(status_text) = v["status"].as_str() {
        for line in status_text.lines() {
            if let Some(rest) = line.strip_prefix("## ") {
                if branch.is_empty() {
                    let header = rest
                        .strip_prefix("No commits yet on ")
                        .or_else(|| rest.strip_prefix("Initial commit on "))
                        .unwrap_or(rest);
                    let name = header
                        .split("...")
                        .next()
                        .unwrap_or(header)
                        .split_whitespace()
                        .next()
                        .unwrap_or(header)
                        .trim();
                    if !name.is_empty() {
                        branch = name.to_string();
                    }
                }
                continue;
            }
            let bytes = line.as_bytes();
            if bytes.len() < 4 {
                continue;
            }
            let x = bytes[0] as char;
            let y = bytes[1] as char;
            let Some(raw_path) = line.get(3..) else {
                continue;
            };
            let trimmed_path = raw_path.trim();
            if trimmed_path.is_empty() {
                continue;
            }
            // Handle rename lines (`old -> new`) by surfacing the target path cleanly.
            let display_path = trimmed_path
                .rsplit_once(" -> ")
                .map(|(_, new_p)| new_p)
                .unwrap_or(trimmed_path)
                .trim_matches('"')
                .to_string();

            if x == '?' && y == '?' {
                untracked.push(GitFileItem {
                    path: display_path,
                    status: "??".into(),
                    staged: false,
                });
                continue;
            }
            if x != ' ' && x != '!' {
                staged.push(GitFileItem {
                    path: display_path.clone(),
                    status: x.to_string(),
                    staged: true,
                });
            }
            if y != ' ' && y != '!' {
                unstaged.push(GitFileItem {
                    path: display_path,
                    status: y.to_string(),
                    staged: false,
                });
            }
        }
    }

    if branch.is_empty() {
        branch = "HEAD".into();
    }
    let clean = staged.is_empty() && unstaged.is_empty() && untracked.is_empty();
    GitStateView {
        branch,
        clean,
        staged,
        unstaged,
        untracked,
    }
}

pub fn parse_terminal_view(v: &Value) -> TerminalView {
    let running = v["running"].as_bool().unwrap_or(false);
    let screen = v["screen"].as_str().unwrap_or_default();
    let output = if !screen.trim().is_empty() {
        screen.to_string()
    } else if let Some(chunks) = v["chunks"].as_array() {
        let mut combined = String::new();
        for chunk in chunks {
            if let Some(pair) = chunk.as_array() {
                if let Some(text) = pair.get(1).and_then(Value::as_str) {
                    combined.push_str(text);
                }
            } else if let Some(text) = chunk.as_str() {
                combined.push_str(text);
            }
        }
        combined
    } else {
        v["output"].as_str().unwrap_or_default().to_string()
    };
    TerminalView { running, output }
}

pub fn parse_diagnostics(v: &Value) -> Vec<DiagnosticItem> {
    let mut items = Vec::new();

    // 1. Direct LSP/problem list if provided by backend.
    if let Some(arr) = v["diagnostics"]
        .as_array()
        .or_else(|| v["items"].as_array())
        .or_else(|| v.as_array())
    {
        for entry in arr {
            let message = entry["message"]
                .as_str()
                .or_else(|| entry["detail"].as_str())
                .unwrap_or_default()
                .trim()
                .to_string();
            if message.is_empty() {
                continue;
            }
            items.push(DiagnosticItem {
                path: entry["path"]
                    .as_str()
                    .or_else(|| entry["file"].as_str())
                    .unwrap_or("workspace")
                    .to_string(),
                line: entry["line"].as_u64().unwrap_or(0) as u32,
                severity: entry["severity"]
                    .as_str()
                    .unwrap_or("warning")
                    .to_ascii_lowercase(),
                message,
            });
        }
    }

    // 2. Desktop `app_context::diagnostics` health report entries.
    if let Some(access) = v.get("workspace_access") {
        for side in ["host", "agent"] {
            if let Some(checks) = access[side]["checks"].as_array() {
                for check in checks {
                    let status = check["status"]
                        .as_str()
                        .unwrap_or_default()
                        .to_ascii_lowercase();
                    let severity = match status.as_str() {
                        "fail" | "failed" | "error" => "error",
                        "warn" | "warning" => "warning",
                        _ => continue,
                    };
                    let op = check["operation"]
                        .as_str()
                        .or_else(|| check["name"].as_str())
                        .unwrap_or("check");
                    let detail = check["detail"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or("Workspace access check failed.");
                    items.push(DiagnosticItem {
                        path: format!("{side}:{op}"),
                        line: 0,
                        severity: severity.into(),
                        message: detail.to_string(),
                    });
                }
            }
        }
        if let Some(guidance) = access["selection"]["guidance"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
        {
            items.push(DiagnosticItem {
                path: "workspace".into(),
                line: 0,
                severity: "warning".into(),
                message: guidance.to_string(),
            });
        }
    }

    if v["memory"]["readable"].as_bool() == Some(false) {
        let msg = v["memory"]["next_step"]
            .as_str()
            .unwrap_or("Memory vault is unreadable.");
        items.push(DiagnosticItem {
            path: "memory".into(),
            line: 0,
            severity: "error".into(),
            message: msg.to_string(),
        });
    }

    if let Some(failed) = v["sessions"]["failed"].as_u64().filter(|n| *n > 0) {
        items.push(DiagnosticItem {
            path: "sessions".into(),
            line: 0,
            severity: "error".into(),
            message: format!("{failed} failed conversation(s) in this workspace."),
        });
    }
    if let Some(blocked) = v["sessions"]["blocked"].as_u64().filter(|n| *n > 0) {
        items.push(DiagnosticItem {
            path: "sessions".into(),
            line: 0,
            severity: "warning".into(),
            message: format!("{blocked} blocked conversation(s) awaiting review."),
        });
    }

    if let Some(providers) = v["providers"].as_array() {
        if !providers.is_empty()
            && providers
                .iter()
                .all(|p| p["installed"].as_bool() == Some(false))
        {
            items.push(DiagnosticItem {
                path: "providers".into(),
                line: 0,
                severity: "warning".into(),
                message: "No AI provider CLIs detected on desktop PATH.".into(),
            });
        }
    }

    items
}

pub fn parse_models(v: &Value) -> Vec<ModelChoice> {
    v["models"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|m| {
            let id = m["id"].as_str()?.trim().to_string();
            if id.is_empty() {
                return None;
            }
            let label = m["label"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&id)
                .to_string();
            Some(ModelChoice { id, label })
        })
        .collect()
}

fn format_tool_input(value: &Value) -> String {
    if value.is_null() {
        return String::new();
    }
    if let Some(s) = value.as_str() {
        return s.to_string();
    }
    value.to_string()
}

/// Folds VelumCode's `/api/sessions/{id}` replay event stream into compact mobile transcript entries.
pub fn fold_replay(v: &Value) -> ReplayData {
    let mut entries: Vec<ChatEntry> = Vec::new();
    let mut running = v["session"]["running"]
        .as_bool()
        .or_else(|| v["running"].as_bool())
        .unwrap_or(false);
    let mut max_seq: u64 = 0;
    let mut activity: Option<String> = v["session"]["provider_progress"]["detail"]
        .as_str()
        .or_else(|| v["session"]["provider_progress"]["label"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let mut context_pct: Option<u8> = None;

    if let Some(events) = v["events"].as_array() {
        for ev in events {
            if let Some(seq) = ev["seq"].as_u64() {
                max_seq = max_seq.max(seq);
            }
            let payload = if ev.get("event").is_some() {
                &ev["event"]
            } else {
                ev
            };
            let kind = payload["kind"]
                .as_str()
                .or_else(|| payload["type"].as_str())
                .unwrap_or_default();
            match kind {
                "user" | "user_message" | "turn_start" => {
                    if let Some(text) = payload["prompt"]
                        .as_str()
                        .or_else(|| payload["text"].as_str())
                        .filter(|s| !s.trim().is_empty())
                    {
                        entries.push(ChatEntry::User(text.to_string()));
                    }
                    if kind == "turn_start" {
                        running = true;
                        activity = Some("Thinking…".into());
                    }
                }
                "assistant" | "assistant_delta" | "assistant_message" => {
                    if let Some(delta) = payload["text"].as_str() {
                        if !delta.is_empty() {
                            activity = None;
                        }
                        if let Some(ChatEntry::Assistant(buf)) = entries.last_mut() {
                            buf.push_str(delta);
                        } else {
                            entries.push(ChatEntry::Assistant(delta.to_string()));
                        }
                    }
                }
                "reasoning" | "reasoning_delta" => {
                    if let Some(delta) = payload["text"].as_str() {
                        if !delta.is_empty() {
                            if let Some(ChatEntry::Thinking(buf)) = entries.last_mut() {
                                buf.push_str(delta);
                            } else {
                                entries.push(ChatEntry::Thinking(delta.to_string()));
                            }
                        }
                    }
                }
                "activity" => {
                    if let Some(text) = payload["text"].as_str() {
                        let trimmed = text.trim();
                        activity = if trimmed.is_empty() {
                            None
                        } else {
                            Some(trimmed.to_string())
                        };
                    }
                }
                "provider_progress" => {
                    if let Some(text) = payload["progress"]["detail"]
                        .as_str()
                        .or_else(|| payload["progress"]["label"].as_str())
                    {
                        let trimmed = text.trim();
                        if !trimmed.is_empty() {
                            activity = Some(trimmed.to_string());
                        }
                    }
                }
                "usage" => {
                    if let Some(pct) = payload["context_pct"].as_u64() {
                        context_pct = Some(pct.min(100) as u8);
                    } else if let Some(ctx) = payload.get("context") {
                        if let (Some(used), Some(window)) = (
                            ctx["used_tokens"].as_u64(),
                            ctx["window_tokens"].as_u64().filter(|w| *w > 0),
                        ) {
                            let pct = (used.saturating_mul(100) / window).min(100) as u8;
                            context_pct = Some(pct);
                        }
                    }
                }
                "usage_reset" => {
                    context_pct = None;
                }
                "tool_start" => {
                    let id = payload["task_id"]
                        .as_str()
                        .or_else(|| payload["call_id"].as_str())
                        .unwrap_or("")
                        .to_string();
                    let name = payload["name"].as_str().unwrap_or("tool").to_string();
                    let target = payload["detail"].as_str().unwrap_or("").to_string();
                    let input = payload
                        .get("input")
                        .map(format_tool_input)
                        .unwrap_or_default();
                    activity = Some(format!("Running {name}…"));
                    entries.push(ChatEntry::Tool {
                        id,
                        name,
                        target,
                        input,
                        detail: String::new(),
                        status: "running".into(),
                    });
                }
                "tool_input" => {
                    let tid = payload["task_id"]
                        .as_str()
                        .or_else(|| payload["call_id"].as_str())
                        .unwrap_or("");
                    let formatted = payload
                        .get("input")
                        .map(format_tool_input)
                        .unwrap_or_default();
                    let new_target = payload["detail"].as_str().unwrap_or("");
                    if let Some(ChatEntry::Tool { target, input, .. }) =
                        entries.iter_mut().rev().find(|e| {
                            matches!(e, ChatEntry::Tool { id, .. } if tid.is_empty() || id == tid)
                        })
                    {
                        if target.is_empty() && !new_target.is_empty() {
                            *target = new_target.to_string();
                        }
                        if !formatted.is_empty() {
                            if !input.is_empty() {
                                input.push('\n');
                            }
                            input.push_str(&formatted);
                        }
                    }
                }
                "tool_delta" => {
                    let tid = payload["task_id"]
                        .as_str()
                        .or_else(|| payload["call_id"].as_str())
                        .unwrap_or("");
                    let text = payload["text"].as_str().unwrap_or("");
                    if !text.is_empty() {
                        if let Some(ChatEntry::Tool { detail, .. }) =
                            entries.iter_mut().rev().find(|e| {
                                matches!(e, ChatEntry::Tool { id, .. } if tid.is_empty() || id == tid)
                            })
                        {
                            detail.push_str(text);
                        }
                    }
                }
                "tool_result" => {
                    let tid = payload["task_id"]
                        .as_str()
                        .or_else(|| payload["call_id"].as_str())
                        .unwrap_or("");
                    let text = payload["text"].as_str().unwrap_or("");
                    if !text.is_empty() {
                        if let Some(ChatEntry::Tool { detail, .. }) =
                            entries.iter_mut().rev().find(|e| {
                                matches!(e, ChatEntry::Tool { id, .. } if tid.is_empty() || id == tid)
                            })
                        {
                            if !detail.is_empty() {
                                detail.push('\n');
                            }
                            detail.push_str(text);
                        }
                    }
                }
                "tool_end" => {
                    let tid = payload["task_id"]
                        .as_str()
                        .or_else(|| payload["call_id"].as_str())
                        .unwrap_or("");
                    let st = payload["status"].as_str().unwrap_or("completed");
                    let reason = payload["reason"].as_str().unwrap_or("");
                    if let Some(ChatEntry::Tool { status, detail, .. }) =
                        entries.iter_mut().rev().find(|e| {
                            matches!(e, ChatEntry::Tool { id, .. } if tid.is_empty() || id == tid)
                        })
                    {
                        *status = st.to_string();
                        if detail.is_empty() && !reason.is_empty() {
                            detail.push_str(reason);
                        }
                    }
                }
                "steer_injected" => {
                    if let Some(t) = payload["text"].as_str() {
                        entries.push(ChatEntry::Steer(t.to_string()));
                    }
                }
                "notice" => {
                    if let Some(t) = payload["text"].as_str() {
                        entries.push(ChatEntry::Notice {
                            text: t.to_string(),
                            error: false,
                        });
                    }
                }
                "turn_end" => {
                    running = false;
                    activity = None;
                    let st = payload["status"].as_str().unwrap_or("completed");
                    if st != "completed" {
                        if let Some(reason) = payload["reason"].as_str() {
                            entries.push(ChatEntry::Notice {
                                text: reason.to_string(),
                                error: true,
                            });
                        }
                    }
                }
                _ => {}
            }
        }
    }

    let next_seq = v["next_seq"]
        .as_u64()
        .or_else(|| v["session"]["revision"].as_u64())
        .unwrap_or(max_seq);

    if !running {
        activity = None;
    }

    let mut pending = Vec::new();
    if let Some(reqs) = v["interactions"]["requests"].as_array() {
        for r in reqs {
            if r["status"].as_str() != Some("pending") {
                continue;
            }
            let id = r["id"].as_str().unwrap_or("").to_string();
            let title = r["title"]
                .as_str()
                .or_else(|| r["question"].as_str())
                .unwrap_or("Action required")
                .to_string();
            let detail = r["detail"]
                .as_str()
                .or_else(|| r["summary"].as_str())
                .unwrap_or("")
                .to_string();
            let choices = r["choices"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter_map(|c| {
                    let cid = c["id"].as_str()?.to_string();
                    let lbl = c["label"].as_str().unwrap_or(&cid).to_string();
                    Some((cid, lbl))
                })
                .collect();
            pending.push(PendingInteraction {
                id,
                title,
                detail,
                choices,
            });
        }
    }

    ReplayData {
        entries,
        running,
        next_seq,
        pending,
        activity,
        context_pct,
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct PairStatus {
    pub claim_id: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_replay_events_with_kind_tag_and_streaming_telemetry() {
        let sample = json!({
            "session": { "id": "s1", "running": true, "revision": 11 },
            "events": [
                {"seq": 1, "event": {"kind": "turn_start", "prompt": "Fix the bug", "remote": true}},
                {"seq": 2, "event": {"kind": "reasoning", "id": "r1", "text": "Inspecting "}},
                {"seq": 3, "event": {"kind": "reasoning", "id": "r1", "text": "replay parser."}},
                {"seq": 4, "event": {"kind": "activity", "text": "Scanning repository…"}},
                {"seq": 5, "event": {"kind": "tool_start", "task_id": "t1", "name": "patch"}},
                {"seq": 6, "event": {"kind": "tool_input", "task_id": "t1", "detail": "src/api.rs", "input": {"path": "src/api.rs"}}},
                {"seq": 7, "event": {"kind": "tool_delta", "task_id": "t1", "text": "@@ -1 +1 @@\n"}},
                {"seq": 8, "event": {"kind": "tool_result", "task_id": "t1", "text": "-old\n+new"}},
                {"seq": 9, "event": {"kind": "tool_end", "task_id": "t1", "status": "completed"}},
                {"seq": 10, "event": {"kind": "usage", "context": {"used_tokens": 50_000, "window_tokens": 200_000, "measured_at": 1}}},
                {"seq": 11, "event": {"kind": "activity", "text": "Finalizing answer…"}}
            ],
            "interactions": {"requests": []}
        });
        let data = fold_replay(&sample);
        assert!(data.running);
        assert_eq!(data.next_seq, 11);
        assert_eq!(data.context_pct, Some(25));
        assert_eq!(data.activity.as_deref(), Some("Finalizing answer…"));
        assert_eq!(data.entries.len(), 3);
        assert!(matches!(&data.entries[0], ChatEntry::User(s) if s == "Fix the bug"));
        assert!(
            matches!(&data.entries[1], ChatEntry::Thinking(s) if s == "Inspecting replay parser.")
        );
        assert!(matches!(
            &data.entries[2],
            ChatEntry::Tool { name, target, input, detail, status, .. }
            if name == "patch"
                && target == "src/api.rs"
                && input.contains("src/api.rs")
                && detail.contains("@@ -1 +1 @@")
                && detail.contains("+new")
                && status == "completed"
        ));
    }

    #[test]
    fn folds_legacy_type_events_and_clears_activity_on_turn_end() {
        let sample = json!({
            "running": false,
            "next_seq": 5,
            "events": [
                {"event": {"type": "turn_start", "prompt": "Legacy prompt"}},
                {"event": {"type": "reasoning_delta", "text": "Thinking"}},
                {"event": {"type": "assistant_delta", "text": "Fixed "}},
                {"event": {"type": "assistant_delta", "text": "cleanly."}},
                {"event": {"type": "turn_end", "status": "completed"}}
            ],
            "interactions": {"requests": []}
        });
        let data = fold_replay(&sample);
        assert!(!data.running);
        assert_eq!(data.next_seq, 5);
        assert_eq!(data.activity, None);
        assert_eq!(data.entries.len(), 3);
        assert!(matches!(&data.entries[0], ChatEntry::User(s) if s == "Legacy prompt"));
        assert!(matches!(&data.entries[1], ChatEntry::Thinking(s) if s == "Thinking"));
        assert!(matches!(&data.entries[2], ChatEntry::Assistant(s) if s == "Fixed cleanly."));
    }

    #[test]
    fn parses_git_porcelain_state_with_mixed_and_utf8_paths() {
        let sample = json!({
            "current": "feat/mobile",
            "status": "## feat/mobile...origin/feat/mobile [ahead 2]\nM  src/api.rs\n M src/ui.rs\nMM src/lib.rs\nR  old.rs -> src/new_é.rs\n?? notes.md\n"
        });
        let git = parse_git_state(&sample);
        assert_eq!(git.branch, "feat/mobile");
        assert!(!git.clean);
        assert_eq!(git.staged.len(), 3);
        assert_eq!(git.staged[0].path, "src/api.rs");
        assert_eq!(git.staged[2].path, "src/new_é.rs");
        assert_eq!(git.unstaged.len(), 2);
        assert_eq!(git.unstaged[0].path, "src/ui.rs");
        assert_eq!(git.unstaged[1].path, "src/lib.rs");
        assert_eq!(git.untracked.len(), 1);
        assert_eq!(git.untracked[0].path, "notes.md");

        let clean = parse_git_state(&json!({ "current": "main", "status": "## main\n" }));
        assert!(clean.clean);
        assert_eq!(clean.branch, "main");
    }

    #[test]
    fn parses_diagnostics_from_desktop_report_and_lsp_items() {
        let report = json!({
            "workspace_access": {
                "host": {
                    "checks": [
                        {"operation": "read", "status": "pass", "detail": "ok"},
                        {"operation": "write", "status": "fail", "detail": "Permission denied"}
                    ]
                },
                "agent": { "checks": [] },
                "selection": { "guidance": "Pick a project subfolder." }
            },
            "memory": { "readable": false, "next_step": "Vault locked." },
            "sessions": { "active": 1, "failed": 2, "blocked": 1 },
            "providers": [
                {"provider": "codex", "installed": true}
            ]
        });
        let items = parse_diagnostics(&report);
        assert_eq!(items.len(), 5);
        assert_eq!(items[0].path, "host:write");
        assert_eq!(items[0].severity, "error");
        assert_eq!(items[1].severity, "warning");
        assert_eq!(items[2].path, "memory");
        assert_eq!(items[3].path, "sessions");
        assert_eq!(items[4].severity, "warning");
    }

    #[test]
    fn parses_beads_models_and_terminal_views() {
        let beads = parse_beads_view(&json!({
            "workspace": "C:/repo",
            "snapshot": { "ready": [] },
            "policy": { "mode": "advisory" },
            "convoy": { "status": "running" },
            "waves": [ { "wave": 0 } ]
        }));
        assert_eq!(beads.workspace, "C:/repo");
        assert!(beads.convoy.is_some());
        assert_eq!(beads.waves.len(), 1);

        let models = parse_models(&json!({
            "models": [
                {"id": "gpt-5.4", "label": "GPT-5.4"},
                {"id": "claude-opus-4-6", "label": ""}
            ]
        }));
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].label, "GPT-5.4");
        assert_eq!(models[1].label, "claude-opus-4-6");

        let term = parse_terminal_view(&json!({
            "open": true,
            "running": true,
            "screen": "",
            "chunks": [[1, "$ ls\n"], [2, "Cargo.toml\n"]]
        }));
        assert!(term.running);
        assert_eq!(term.output, "$ ls\nCargo.toml\n");
    }
}
