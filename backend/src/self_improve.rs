//! Hermes-inspired closed-loop self-improvement engine.
//!
//! Coordinates three complementary mechanisms natively in Rust:
//! 1. **Proactive learning contract** (`<velum-learning-loop>`): injected once
//!    per prompt-reuse window so every provider knows when to load skills, patch
//!    stale skills, record reusable procedures via `skill_manage`, and store
//!    compact cross-session facts via `memory_manage`.
//! 2. **Automatic turn-end learning nudge** (`<velum-learning-nudge>`): tracks
//!    tool calls and recovered errors per turn; after complex turns where the
//!    agent didn't already update skills/memory, queues a lightweight reflection
//!    nudge into the next turn at zero extra API cost.
//! 3. **Isolated Background Curator (`reflect_now`)**: optionally runs on demand
//!    (via the GPUI "Reflect & Learn" button or `self_improve_reflect` MCP tool)
//!    or automatically when `auto_background_reflect` is enabled, spawning an
//!    isolated subagent over the recent transcript to crystallize skills and
//!    distill durable profile memory.

use crate::app_handle::AppHandle;
use crate::providers::Provider;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_EVENTS: usize = 80;
const MAX_EXCERPT_CHARS: usize = 12_000;

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelfImproveConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub auto_nudge: bool,
    #[serde(default)]
    pub auto_background_reflect: bool,
    #[serde(default = "default_tool_threshold")]
    pub nudge_tool_threshold: usize,
    #[serde(default = "default_min_turns")]
    pub min_turns_between_nudges: usize,
}

fn default_true() -> bool {
    true
}

fn default_tool_threshold() -> usize {
    5
}

fn default_min_turns() -> usize {
    2
}

impl Default for SelfImproveConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            auto_nudge: true,
            auto_background_reflect: false,
            nudge_tool_threshold: default_tool_threshold(),
            min_turns_between_nudges: default_min_turns(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelfImproveStats {
    #[serde(default)]
    pub skills_created: u64,
    #[serde(default)]
    pub skills_patched: u64,
    #[serde(default)]
    pub memories_updated: u64,
    #[serde(default)]
    pub nudges_queued: u64,
    #[serde(default)]
    pub reflections_run: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LearningEvent {
    pub id: String,
    pub ts: i64,
    pub kind: String,
    pub target: String,
    pub summary: String,
    #[serde(default)]
    pub session_id: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelfImproveSnapshot {
    #[serde(default)]
    pub config: SelfImproveConfig,
    #[serde(default)]
    pub stats: SelfImproveStats,
    #[serde(default)]
    pub events: Vec<LearningEvent>,
    #[serde(default)]
    pub reflecting_sessions: Vec<String>,
    #[serde(default)]
    pub pending_nudges: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiskStore {
    #[serde(default)]
    config: SelfImproveConfig,
    #[serde(default)]
    stats: SelfImproveStats,
    #[serde(default)]
    events: Vec<LearningEvent>,
}

#[derive(Clone, Debug)]
pub struct TurnObservation {
    pub session_id: String,
    pub workspace: String,
    pub provider: Provider,
    pub model: Option<String>,
    pub tool_calls: usize,
    pub tool_errors: usize,
    pub did_skill_manage: bool,
    pub did_memory_manage: bool,
    pub skills_viewed: Vec<String>,
    pub user_prompt: String,
    pub assistant_answer: String,
}

#[derive(Clone, Debug)]
struct PendingNudge {
    message: String,
    #[allow(dead_code)]
    created_at: i64,
}

#[derive(Default)]
struct RuntimeTracker {
    turns_since_nudge: HashMap<String, usize>,
    pending_nudges: HashMap<String, PendingNudge>,
    reflecting: HashSet<String>,
}

pub struct SelfImproveState {
    path: PathBuf,
    disk: Mutex<DiskStore>,
    runtime: Mutex<RuntimeTracker>,
}

impl SelfImproveState {
    pub fn new(root: &Path) -> Self {
        let path = root.join("self-improve.json");
        let disk = fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<DiskStore>(&raw).ok())
            .unwrap_or_default();
        Self {
            path,
            disk: Mutex::new(disk),
            runtime: Mutex::new(RuntimeTracker::default()),
        }
    }

    fn persist_locked(&self, disk: &DiskStore) {
        if let Some(parent) = self.path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(disk) {
            let tmp = self.path.with_extension("json.tmp");
            if fs::write(&tmp, json).is_ok() {
                let _ = fs::rename(&tmp, &self.path);
            }
        }
    }

    pub fn snapshot(&self) -> SelfImproveSnapshot {
        let disk = self
            .disk
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let rt = self.runtime.lock().unwrap_or_else(|p| p.into_inner());
        let mut reflecting_sessions: Vec<String> = rt.reflecting.iter().cloned().collect();
        reflecting_sessions.sort();
        SelfImproveSnapshot {
            config: disk.config,
            stats: disk.stats,
            events: disk.events,
            reflecting_sessions,
            pending_nudges: rt.pending_nudges.len(),
        }
    }

    pub fn update_config(&self, config: SelfImproveConfig) -> SelfImproveSnapshot {
        {
            let mut disk = self.disk.lock().unwrap_or_else(|p| p.into_inner());
            disk.config = SelfImproveConfig {
                nudge_tool_threshold: config.nudge_tool_threshold.clamp(2, 30),
                min_turns_between_nudges: config.min_turns_between_nudges.clamp(1, 20),
                ..config
            };
            self.persist_locked(&disk);
        }
        self.snapshot()
    }

    /// Always-on compact self-improvement contract injected once per reuse window.
    pub fn directive_block(&self) -> String {
        let enabled = self
            .disk
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .config
            .enabled;
        if !enabled {
            return String::new();
        }
        concat!(
            "<velum-learning-loop>\n",
            "Closed-loop self-improvement rules:\n",
            "1. Skills first: scan <velum-skills-index> before starting work and load any relevant skill via `skill_view(id)`.\n",
            "2. Capture reusable lessons: after solving a non-trivial workflow, recovering from a subtle pitfall, or receiving a task-specific correction, save or refine a skill with `skill_manage` (`create` or `patch`). Write imperative rules + why (never dated logs or incident narration). Extend existing skills before creating new ones.\n",
            "3. Heal stale skills: if a loaded skill had wrong commands, outdated paths, or missing pitfalls you hit, patch it with `skill_manage(action=\"patch\")` before finishing.\n",
            "4. Durable Profile Memory: use `memory_manage` only for compact facts that apply across EVERY session (user role/preferences, stable environment facts, standing conventions). Write declarative facts, never imperative directives.\n",
            "</velum-learning-loop>\n\n"
        )
        .to_string()
    }

    /// Drain any pending self-improvement nudge queued at the end of a prior turn.
    pub fn drain_nudge_block(&self, session_id: &str) -> String {
        let pending = {
            let mut rt = self.runtime.lock().unwrap_or_else(|p| p.into_inner());
            rt.pending_nudges.remove(session_id)
        };
        match pending {
            Some(nudge) => format!(
                "<velum-learning-nudge>\n{}\n</velum-learning-nudge>\n\n",
                nudge.message
            ),
            None => String::new(),
        }
    }

    pub fn record_event(
        &self,
        kind: &str,
        target: &str,
        summary: &str,
        session_id: &str,
    ) {
        let mut disk = self.disk.lock().unwrap_or_else(|p| p.into_inner());
        match kind {
            "skill_created" => disk.stats.skills_created += 1,
            "skill_patched" | "skill_file" => disk.stats.skills_patched += 1,
            "memory_updated" => disk.stats.memories_updated += 1,
            "nudge_queued" => disk.stats.nudges_queued += 1,
            "reflection_completed" => disk.stats.reflections_run += 1,
            _ => {}
        }
        let ts = now_secs();
        let ev = LearningEvent {
            id: format!("le-{ts}-{}", disk.events.len()),
            ts,
            kind: kind.to_string(),
            target: target.chars().take(80).collect(),
            summary: summary.chars().take(240).collect(),
            session_id: session_id.to_string(),
        };
        disk.events.insert(0, ev);
        disk.events.truncate(MAX_EVENTS);
        self.persist_locked(&disk);
    }

    /// Evaluate a completed turn for learning signals (multi-step tool work or
    /// error recovery). Returns `true` if a background reflection pass should be
    /// triggered by the caller.
    pub fn observe_turn(&self, obs: &TurnObservation) -> bool {
        let cfg = self
            .disk
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .config
            .clone();
        if !cfg.enabled {
            return false;
        }
        // If the agent already updated skills or durable memory on this turn, reset cadence.
        if obs.did_skill_manage || obs.did_memory_manage {
            let mut rt = self.runtime.lock().unwrap_or_else(|p| p.into_inner());
            rt.turns_since_nudge.insert(obs.session_id.clone(), 0);
            rt.pending_nudges.remove(&obs.session_id);
            return false;
        }

        let complex = obs.tool_calls >= cfg.nudge_tool_threshold || obs.tool_errors > 0;
        if !complex {
            let mut rt = self.runtime.lock().unwrap_or_else(|p| p.into_inner());
            let counter = rt.turns_since_nudge.entry(obs.session_id.clone()).or_insert(0);
            *counter = counter.saturating_add(1);
            return false;
        }

        let should_fire = {
            let mut rt = self.runtime.lock().unwrap_or_else(|p| p.into_inner());
            let turns = rt.turns_since_nudge.entry(obs.session_id.clone()).or_insert(cfg.min_turns_between_nudges);
            *turns = turns.saturating_add(1);
            if *turns >= cfg.min_turns_between_nudges {
                *turns = 0;
                true
            } else {
                false
            }
        };

        if !should_fire {
            return false;
        }

        if cfg.auto_nudge {
            let mut reasons = Vec::new();
            if obs.tool_calls >= cfg.nudge_tool_threshold {
                reasons.push(format!("completed a {}-tool workflow", obs.tool_calls));
            }
            if obs.tool_errors > 0 {
                reasons.push(format!("recovered from {} tool error(s)", obs.tool_errors));
            }
            let viewed_note = if obs.skills_viewed.is_empty() {
                String::new()
            } else {
                format!(
                    " Loaded skills ({}) may also deserve a patch if anything was stale or missing.",
                    obs.skills_viewed.join(", ")
                )
            };
            let msg = format!(
                "Self-improvement check: your previous turn {}. Before moving on, check if any non-trivial procedure, workaround, or pitfall belongs in a reusable skill (`skill_manage`) or if a stable user/environment fact belongs in compact profile memory (`memory_manage`).{} Skip silently if nothing durable was learned.",
                reasons.join(" and "),
                viewed_note
            );
            {
                let mut rt = self.runtime.lock().unwrap_or_else(|p| p.into_inner());
                rt.pending_nudges.insert(
                    obs.session_id.clone(),
                    PendingNudge {
                        message: msg,
                        created_at: now_secs(),
                    },
                );
            }
            self.record_event(
                "nudge_queued",
                &obs.session_id,
                &format!(
                    "Queued reflection nudge ({} tool calls, {} errors).",
                    obs.tool_calls, obs.tool_errors
                ),
                &obs.session_id,
            );
        }

        cfg.auto_background_reflect
    }

    fn try_start_reflect(&self, session_id: &str) -> bool {
        let mut rt = self.runtime.lock().unwrap_or_else(|p| p.into_inner());
        rt.reflecting.insert(session_id.to_string())
    }

    fn finish_reflect(&self, session_id: &str) {
        let mut rt = self.runtime.lock().unwrap_or_else(|p| p.into_inner());
        rt.reflecting.remove(session_id);
    }
}

pub fn setup(app: &AppHandle) {
    let root = crate::paths::config_dir_override()
        .unwrap_or_else(|| app.path().app_config_dir().expect("app config directory"));
    app.manage(SelfImproveState::new(&root));
}

pub fn observe_completed_turn(app: &AppHandle, obs: TurnObservation) {
    let Some(state) = app.try_state::<SelfImproveState>() else {
        return;
    };
    let should_bg_reflect = state.observe_turn(&obs);
    if should_bg_reflect {
        let excerpt = format!(
            "User request:\n{}\n\nAssistant result:\n{}",
            obs.user_prompt.chars().take(4000).collect::<String>(),
            obs.assistant_answer.chars().take(6000).collect::<String>()
        );
        let _ = spawn_reflection(
            app.clone(),
            obs.session_id,
            obs.workspace,
            obs.provider,
            obs.model,
            excerpt,
        );
    }
}

/// Spawn an isolated background Curator pass that inspects a session excerpt,
/// compares it against installed skills and durable profile memory, and applies
/// targeted `skill_manage` / `memory_manage` improvements automatically.
pub fn spawn_reflection(
    app: AppHandle,
    session_id: String,
    workspace: String,
    provider: Provider,
    model: Option<String>,
    excerpt: String,
) -> Result<Value, String> {
    let state = app.state::<SelfImproveState>();
    let key = if session_id.trim().is_empty() {
        "manual".to_string()
    } else {
        session_id.clone()
    };
    if !state.try_start_reflect(&key) {
        return Err("A reflection pass is already running for this session.".into());
    }
    let trimmed_excerpt: String = excerpt.trim().chars().take(MAX_EXCERPT_CHARS).collect();
    if trimmed_excerpt.is_empty() {
        state.finish_reflect(&key);
        return Err("Nothing in the active conversation to reflect on yet.".into());
    }

    let skills_idx = app.state::<crate::skills::SkillState>().index_block();
    let profile_mem = app
        .try_state::<crate::profile_memory::ProfileMemoryState>()
        .map(|s| s.prompt_block())
        .unwrap_or_default();

    let goal = "Review this completed conversation as VelumCode's Self-Improvement Curator. Identify ONLY genuinely reusable procedures, pitfalls, user corrections, or durable cross-session facts. Use `skill_view` + `skill_manage` (`patch` existing skills first, or `create` a compact skill if truly new) and/or `memory_manage` (atomic batch, concise declarative facts). Do NOT create redundant skills or store temporary task progress. Reply with a concise 1-3 bullet summary of what you updated (or 'No durable updates needed').".to_string();
    let context = format!(
        "Workspace: {workspace}\n\n{profile_mem}{skills_idx}Conversation excerpt to review:\n<conversation>\n{trimmed_excerpt}\n</conversation>"
    );

    let key_bg = key.clone();
    std::thread::spawn(move || {
        let mut task = json!({
            "goal": goal,
            "context": context,
            "provider": provider.command(),
        });
        if let Some(m) = model.filter(|m| !m.trim().is_empty()) {
            task["model"] = json!(m);
        }
        let outcome = app.state::<crate::subagents::SubagentState>().spawn_batch(
            &PathBuf::from(&workspace),
            &[task],
            provider.command(),
            180,
        );
        let state = app.state::<SelfImproveState>();
        state.finish_reflect(&key_bg);
        match outcome {
            Ok(val) => {
                let summary_text = val["results"][0]["summary"]
                    .as_str()
                    .or_else(|| val["summary"].as_str())
                    .unwrap_or("Reflection completed.");
                let first_line = summary_text
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("Reflection completed.")
                    .trim();
                state.record_event("reflection_completed", &key_bg, first_line, &key_bg);
            }
            Err(err) => {
                state.record_event("reflection_failed", &key_bg, &err, &key_bg);
            }
        }
    });

    Ok(json!({
        "ok": true,
        "started": true,
        "sessionId": key,
        "message": "Self-improvement reflection started in background."
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queues_nudge_on_complex_turn_and_resets_when_agent_learns() {
        let dir = std::env::temp_dir().join(format!(
            "velum-self-improve-test-{}",
            now_secs()
        ));
        let _ = fs::remove_dir_all(&dir);
        let st = SelfImproveState::new(&dir);

        // First complex turn should queue a nudge immediately.
        let obs = TurnObservation {
            session_id: "sess-1".into(),
            workspace: ".".into(),
            provider: Provider::Codex,
            model: None,
            tool_calls: 6,
            tool_errors: 1,
            did_skill_manage: false,
            did_memory_manage: false,
            skills_viewed: vec!["gpui-perf".into()],
            user_prompt: "Fix perf".into(),
            assistant_answer: "Fixed".into(),
        };
        assert!(!st.observe_turn(&obs)); // auto_background_reflect defaults false
        let nudge = st.drain_nudge_block("sess-1");
        assert!(nudge.contains("6-tool workflow"));
        assert!(nudge.contains("recovered from 1 tool error"));
        assert!(nudge.contains("gpui-perf"));
        // Drained once -> empty on second call
        assert!(st.drain_nudge_block("sess-1").is_empty());

        // Turn where agent already called skill_manage does not queue a nudge
        let mut learned = obs.clone();
        learned.did_skill_manage = true;
        st.observe_turn(&learned);
        assert!(st.drain_nudge_block("sess-1").is_empty());

        let snap = st.snapshot();
        assert_eq!(snap.stats.nudges_queued, 1);
        let _ = fs::remove_dir_all(&dir);
    }
}
