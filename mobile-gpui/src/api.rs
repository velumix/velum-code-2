//! Pure-Rust HTTP client for VelumCode 2.0 Remote API (LAN, Tailscale, Tunnel, USB).
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;

#[derive(Clone, Debug, Default)]
pub struct Client {
    pub base_url: String,
    pub token: String,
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
                format!("HTTP {code}: {}", body.chars().take(160).collect::<String>())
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
        resp.into_json::<Value>().map_err(|e| format!("Invalid JSON: {e}"))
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
        resp.into_json::<Value>().map_err(|e| format!("Invalid JSON: {e}"))
    }

    pub fn me(&self) -> Result<(String, String), String> {
        let v = self.get_json("/api/me")?;
        let computer = v["computer"].as_str().unwrap_or("Velum Desktop").to_string();
        let device = v["device"]["name"].as_str().unwrap_or("Mobile").to_string();
        Ok((computer, device))
    }

    pub fn pair_claim(&self, invitation: &str, claim_id: &str, name: &str) -> Result<Value, String> {
        self.post_json(
            "/api/pair/claim",
            json!({
                "invitation": invitation,
                "claim": claim_id,
                "name": name,
            }),
        )
    }

    /// Returns `Ok(Some(token))` once desktop approves, or `Ok(None)` while still pending.
    pub fn pair_finish(&self, claim_id: &str) -> Result<Option<(String, String)>, String> {
        let v = self.post_json("/api/pair/finish", json!({ "claim": claim_id }))?;
        if v["status"].as_str() == Some("paired") {
            let token = v["token"]
                .as_str()
                .ok_or("Desktop paired without returning bearer token — update VelumCode 2.0 desktop.")?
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
        let v = self.post_json(
            "/api/sessions/new",
            json!({ "workspace": workspace, "provider": provider }),
        )?;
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

    pub fn respond_choice(&self, session_id: &str, request_id: &str, choice_id: &str) -> Result<(), String> {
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
}

/// Folds VelumCode's `/api/sessions/{id}` replay event stream into compact mobile transcript entries.
pub fn fold_replay(v: &Value) -> ReplayData {
    let mut entries: Vec<ChatEntry> = Vec::new();
    let mut running = v["running"].as_bool().unwrap_or(false);
    let next_seq = v["next_seq"].as_u64().unwrap_or(0);

    if let Some(events) = v["events"].as_array() {
        for ev in events {
            let payload = if ev.get("event").is_some() {
                &ev["event"]
            } else {
                ev
            };
            let kind = payload["type"].as_str().unwrap_or_default();
            match kind {
                "user_message" | "turn_start" => {
                    if let Some(text) = payload["prompt"]
                        .as_str()
                        .or_else(|| payload["text"].as_str())
                        .filter(|s| !s.trim().is_empty())
                    {
                        entries.push(ChatEntry::User(text.to_string()));
                    }
                    if kind == "turn_start" {
                        running = true;
                    }
                }
                "assistant_delta" => {
                    if let Some(delta) = payload["text"].as_str() {
                        if let Some(ChatEntry::Assistant(buf)) = entries.last_mut() {
                            buf.push_str(delta);
                        } else {
                            entries.push(ChatEntry::Assistant(delta.to_string()));
                        }
                    }
                }
                "reasoning_delta" => {
                    if let Some(delta) = payload["text"].as_str() {
                        if let Some(ChatEntry::Thinking(buf)) = entries.last_mut() {
                            buf.push_str(delta);
                        } else {
                            entries.push(ChatEntry::Thinking(delta.to_string()));
                        }
                    }
                }
                "tool_start" => {
                    let id = payload["task_id"]
                        .as_str()
                        .or_else(|| payload["call_id"].as_str())
                        .unwrap_or("")
                        .to_string();
                    let name = payload["name"].as_str().unwrap_or("tool").to_string();
                    let target = payload["detail"].as_str().unwrap_or("").to_string();
                    let input = payload["input"]
                        .as_str()
                        .map(str::to_owned)
                        .or_else(|| {
                            payload
                                .get("input")
                                .filter(|x| !x.is_null())
                                .map(|x| x.to_string())
                        })
                        .unwrap_or_default();
                    entries.push(ChatEntry::Tool {
                        id,
                        name,
                        target,
                        input,
                        detail: String::new(),
                        status: "running".into(),
                    });
                }
                "tool_result" => {
                    let tid = payload["task_id"].as_str().unwrap_or("");
                    let text = payload["text"].as_str().unwrap_or("");
                    if !text.is_empty() {
                        if let Some(ChatEntry::Tool { detail, .. }) = entries.iter_mut().rev().find(|e| {
                            matches!(e, ChatEntry::Tool { id, .. } if tid.is_empty() || id == tid)
                        }) {
                            if !detail.is_empty() {
                                detail.push('\n');
                            }
                            detail.push_str(text);
                        }
                    }
                }
                "tool_end" => {
                    let tid = payload["task_id"].as_str().unwrap_or("");
                    let st = payload["status"].as_str().unwrap_or("completed");
                    if let Some(ChatEntry::Tool { status, .. }) = entries.iter_mut().rev().find(|e| {
                        matches!(e, ChatEntry::Tool { id, .. } if tid.is_empty() || id == tid)
                    }) {
                        *status = st.to_string();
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
    fn folds_replay_events_into_chat_and_tool_entries() {
        let sample = json!({
            "running": false,
            "next_seq": 5,
            "events": [
                {"event": {"type": "turn_start", "prompt": "Fix the bug"}},
                {"event": {"type": "tool_start", "task_id": "t1", "name": "patch", "detail": "src/main.rs"}},
                {"event": {"type": "tool_result", "task_id": "t1", "text": "@@ -1 +1 @@\n-old\n+new"}},
                {"event": {"type": "tool_end", "task_id": "t1", "status": "completed"}},
                {"event": {"type": "assistant_delta", "text": "Fixed "}},
                {"event": {"type": "assistant_delta", "text": "cleanly."}},
                {"event": {"type": "turn_end", "status": "completed"}}
            ],
            "interactions": {"requests": []}
        });
        let data = fold_replay(&sample);
        assert!(!data.running);
        assert_eq!(data.entries.len(), 3);
        assert!(matches!(&data.entries[0], ChatEntry::User(s) if s == "Fix the bug"));
        assert!(matches!(&data.entries[1], ChatEntry::Tool { name, status, .. } if name == "patch" && status == "completed"));
        assert!(matches!(&data.entries[2], ChatEntry::Assistant(s) if s == "Fixed cleanly."));
    }
}
