//! Hermes-inspired Standalone Routines Engine for VelumCode 2.0.
//!
//! Unlike Kanban-bound automations, a Routine runs directly on a workspace +
//! provider/bot on a cron schedule (or on-demand via Run Now), carries a
//! **persistent Notepad** across runs so successive executions remember prior
//! findings without duplicate alerts, and delivers summaries to the Team Room,
//! Windows notifications, or any configured Discord/Slack/Telegram gateway.
use crate::{
    events::AgentEvent,
    provider_events::Stream,
    provider_models::RunOptions,
    providers::Provider,
    AppHandle,
};
use chrono::Utc;
use croner::Cron;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader},
    path::PathBuf,
    str::FromStr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

const MAX_ROUTINES: usize = 64;
const MAX_RUNS_HISTORY: usize = 40;
const MAX_NOTEPAD_BYTES: usize = 8 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryTarget {
    TeamRoom,
    Toast,
    /// Forward to a configured gateway ID in `gateways::GatewayState`.
    Gateway(String),
}

impl Default for DeliveryTarget {
    fn default() -> Self {
        Self::TeamRoom
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Routine {
    pub id: String,
    pub name: String,
    pub description: String,
    /// Standard 5-field cron expression (e.g. `0 9 * * 1-5`, `*/30 * * * *`).
    pub cron: String,
    pub enabled: bool,
    pub workspace: String,
    pub provider: Provider,
    pub model: String,
    pub bot_id: Option<String>,
    pub prompt: String,
    pub delivery: DeliveryTarget,
    /// Persistent scratchpad carried across runs so the routine avoids duplicate alerts.
    pub notepad: String,
    pub last_run_at: Option<i64>,
    pub last_status: Option<String>,
    pub next_run_at: Option<i64>,
    pub run_count: u64,
    /// Optional catalog blueprint ID this routine was installed from.
    pub blueprint_id: Option<String>,
}

impl Default for Routine {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            description: String::new(),
            cron: "0 9 * * 1-5".into(),
            enabled: true,
            workspace: String::new(),
            provider: Provider::default(),
            model: String::new(),
            bot_id: None,
            prompt: String::new(),
            delivery: DeliveryTarget::TeamRoom,
            notepad: String::new(),
            last_run_at: None,
            last_status: None,
            next_run_at: None,
            run_count: 0,
            blueprint_id: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RoutineRun {
    pub id: String,
    pub routine_id: String,
    pub routine_name: String,
    pub started_at: i64,
    pub elapsed_ms: u64,
    pub status: String,
    pub summary: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RoutinesSnapshot {
    pub enabled: bool,
    pub routines: Vec<Routine>,
    pub runs: Vec<RoutineRun>,
}

pub struct RoutinesState {
    path: PathBuf,
    app: AppHandle,
    data: Arc<Mutex<RoutinesSnapshot>>,
    running: Arc<Mutex<std::collections::HashSet<String>>>,
    stop: Arc<AtomicBool>,
}

pub fn compute_next_run(cron_expr: &str, after_ts: i64) -> Result<i64, String> {
    let parsed = Cron::from_str(cron_expr.trim())
        .map_err(|e| format!("Invalid cron expression '{cron_expr}': {e}"))?;
    let from = chrono::DateTime::from_timestamp(after_ts, 0).unwrap_or_else(Utc::now);
    let next = parsed
        .find_next_occurrence(&from, false)
        .map_err(|e| format!("Could not compute next run for '{cron_expr}': {e}"))?;
    Ok(next.timestamp())
}

impl RoutinesState {
    fn load(app: AppHandle, path: PathBuf) -> Self {
        let mut snap = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<RoutinesSnapshot>(&b).ok())
            .unwrap_or_else(|| RoutinesSnapshot {
                enabled: true,
                routines: Vec::new(),
                runs: Vec::new(),
            });
        let now = Utc::now().timestamp();
        for r in &mut snap.routines {
            if r.enabled && r.next_run_at.is_none() {
                r.next_run_at = compute_next_run(&r.cron, now).ok();
            }
        }
        Self {
            path,
            app,
            data: Arc::new(Mutex::new(snap)),
            running: Arc::new(Mutex::new(std::collections::HashSet::new())),
            stop: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn snapshot(&self) -> RoutinesSnapshot {
        self.data
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub fn running_ids(&self) -> Vec<String> {
        self.running
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .cloned()
            .collect()
    }

    fn save_locked(&self, snap: &RoutinesSnapshot) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        crate::storage::write_json(&self.path, snap)
    }

    pub fn set_scheduler_enabled(&self, enabled: bool) -> Result<RoutinesSnapshot, String> {
        let mut snap = self.data.lock().unwrap_or_else(|p| p.into_inner());
        snap.enabled = enabled;
        self.save_locked(&snap)?;
        Ok(snap.clone())
    }

    pub fn save_routine(&self, mut routine: Routine) -> Result<Routine, String> {
        if routine.name.trim().is_empty() {
            return Err("Give the routine a name.".into());
        }
        if routine.prompt.trim().is_empty() {
            return Err("Provide prompt instructions for the routine.".into());
        }
        let now = Utc::now().timestamp();
        let next = compute_next_run(&routine.cron, now)?;
        if routine.id.trim().is_empty() {
            routine.id = format!("rtn_{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        }
        routine.next_run_at = if routine.enabled { Some(next) } else { None };
        if routine.notepad.len() > MAX_NOTEPAD_BYTES {
            routine.notepad = routine.notepad.chars().take(MAX_NOTEPAD_BYTES).collect();
        }
        let mut snap = self.data.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(existing) = snap.routines.iter_mut().find(|r| r.id == routine.id) {
            routine.run_count = existing.run_count;
            routine.last_run_at = existing.last_run_at;
            routine.last_status = existing.last_status.clone();
            if routine.notepad.is_empty() && !existing.notepad.is_empty() {
                routine.notepad = existing.notepad.clone();
            }
            *existing = routine.clone();
        } else {
            if snap.routines.len() >= MAX_ROUTINES {
                return Err(format!("Maximum of {MAX_ROUTINES} routines reached."));
            }
            snap.routines.push(routine.clone());
        }
        self.save_locked(&snap)?;
        Ok(routine)
    }

    pub fn toggle_routine(&self, id: &str, enabled: bool) -> Result<RoutinesSnapshot, String> {
        let now = Utc::now().timestamp();
        let mut snap = self.data.lock().unwrap_or_else(|p| p.into_inner());
        let r = snap
            .routines
            .iter_mut()
            .find(|r| r.id == id)
            .ok_or_else(|| format!("Routine '{id}' not found."))?;
        r.enabled = enabled;
        r.next_run_at = if enabled {
            compute_next_run(&r.cron, now).ok()
        } else {
            None
        };
        self.save_locked(&snap)?;
        Ok(snap.clone())
    }

    pub fn update_notepad(&self, id: &str, content: String) -> Result<Routine, String> {
        let clipped: String = content.chars().take(MAX_NOTEPAD_BYTES).collect();
        let mut snap = self.data.lock().unwrap_or_else(|p| p.into_inner());
        let r = snap
            .routines
            .iter_mut()
            .find(|r| r.id == id)
            .ok_or_else(|| format!("Routine '{id}' not found."))?;
        r.notepad = clipped;
        let cloned = r.clone();
        self.save_locked(&snap)?;
        Ok(cloned)
    }

    pub fn delete_routine(&self, id: &str) -> Result<RoutinesSnapshot, String> {
        let mut snap = self.data.lock().unwrap_or_else(|p| p.into_inner());
        snap.routines.retain(|r| r.id != id);
        self.save_locked(&snap)?;
        Ok(snap.clone())
    }

    /// Launch a routine asynchronously in a background thread.
    pub fn run_now(&self, id: &str) -> Result<Value, String> {
        let routine = {
            let snap = self.data.lock().unwrap_or_else(|p| p.into_inner());
            snap.routines
                .iter()
                .find(|r| r.id == id)
                .cloned()
                .ok_or_else(|| format!("Routine '{id}' not found."))?
        };
        {
            let mut active = self.running.lock().unwrap_or_else(|p| p.into_inner());
            if !active.insert(routine.id.clone()) {
                return Err(format!("Routine '{}' is already running.", routine.name));
            }
        }
        let app = self.app.clone();
        let data = Arc::clone(&self.data);
        let running = Arc::clone(&self.running);
        let path = self.path.clone();
        let routine_id = routine.id.clone();
        let routine_name = routine.name.clone();
        std::thread::spawn(move || {
            execute_routine_bg(app, data, running, path, routine);
        });
        Ok(json!({
            "started": true,
            "routine_id": routine_id,
            "name": routine_name,
        }))
    }

    fn start_scheduler(&self) {
        let app = self.app.clone();
        let data = Arc::clone(&self.data);
        let running = Arc::clone(&self.running);
        let stop = Arc::clone(&self.stop);
        let path = self.path.clone();
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_secs(20));
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let now = Utc::now().timestamp();
                let due: Vec<Routine> = {
                    let mut snap = data.lock().unwrap_or_else(|p| p.into_inner());
                    if !snap.enabled {
                        continue;
                    }
                    let mut to_run = Vec::new();
                    let mut changed = false;
                    for r in &mut snap.routines {
                        if !r.enabled {
                            continue;
                        }
                        let due_at = r.next_run_at.unwrap_or(i64::MAX);
                        if due_at <= now {
                            r.next_run_at = compute_next_run(&r.cron, now).ok();
                            changed = true;
                            let mut active = running.lock().unwrap_or_else(|p| p.into_inner());
                            if active.insert(r.id.clone()) {
                                to_run.push(r.clone());
                            }
                        }
                    }
                    if changed {
                        let _ = crate::storage::write_json(&path, &*snap);
                    }
                    to_run
                };
                for r in due {
                    let app = app.clone();
                    let data = Arc::clone(&data);
                    let running = Arc::clone(&running);
                    let path = path.clone();
                    std::thread::spawn(move || {
                        execute_routine_bg(app, data, running, path, r);
                    });
                }
            }
        });
    }

    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Extract an optional `<routine-notepad>...</routine-notepad>` update emitted
/// by the agent so each run leaves durable continuity notes for the next run.
pub fn extract_notepad_update(text: &str) -> (String, Option<String>) {
    let start_tag = "<routine-notepad>";
    let end_tag = "</routine-notepad>";
    if let Some(s) = text.find(start_tag) {
        let rest = &text[s + start_tag.len()..];
        if let Some(e) = rest.find(end_tag) {
            let note = rest[..e].trim().to_owned();
            let mut cleaned = String::new();
            cleaned.push_str(text[..s].trim_end());
            let tail = rest[e + end_tag.len()..].trim_start();
            if !tail.is_empty() {
                if !cleaned.is_empty() {
                    cleaned.push_str("\n\n");
                }
                cleaned.push_str(tail);
            }
            return (cleaned, Some(note));
        }
    }
    (text.to_owned(), None)
}

fn execute_routine_bg(
    app: AppHandle,
    data: Arc<Mutex<RoutinesSnapshot>>,
    running: Arc<Mutex<std::collections::HashSet<String>>>,
    path: PathBuf,
    routine: Routine,
) {
    let started = Instant::now();
    let started_at = Utc::now().timestamp();
    let workspace = if routine.workspace.trim().is_empty() {
        crate::pty::home_dir()
    } else {
        PathBuf::from(&routine.workspace)
    };
    let provider = if routine.provider.resolve().is_some() {
        routine.provider
    } else {
        Provider::ALL
            .into_iter()
            .find(|p| p.resolve().is_some())
            .unwrap_or(routine.provider)
    };

    let full_prompt = format!(
        "You are running scheduled Velum Routine '{}' (id: {}).\n\
         Workspace: {}\n\
         {}\
         Instructions:\n{}\n\n\
         If you want to carry state or notes forward to the next run (to avoid duplicate reports), \
         end your reply with a concise `<routine-notepad>...</routine-notepad>` block.",
        routine.name,
        routine.id,
        workspace.display(),
        if routine.notepad.trim().is_empty() {
            String::new()
        } else {
            format!(
                "Persistent Notepad from previous runs:\n<previous-notepad>\n{}\n</previous-notepad>\n\n",
                routine.notepad
            )
        },
        routine.prompt
    );

    let (status, raw_summary) = run_provider_once(provider, &routine.model, &workspace, &full_prompt);
    let (summary, updated_note) = extract_notepad_update(&raw_summary);
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let short_summary: String = summary.chars().take(4_000).collect();

    // Persist run history + optional notepad update.
    {
        let mut snap = data.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(r) = snap.routines.iter_mut().find(|r| r.id == routine.id) {
            r.last_run_at = Some(started_at);
            r.last_status = Some(status.clone());
            r.run_count += 1;
            if r.enabled {
                r.next_run_at = compute_next_run(&r.cron, Utc::now().timestamp()).ok();
            }
            if let Some(note) = updated_note {
                r.notepad = note.chars().take(MAX_NOTEPAD_BYTES).collect();
            }
        }
        snap.runs.insert(
            0,
            RoutineRun {
                id: format!("run_{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
                routine_id: routine.id.clone(),
                routine_name: routine.name.clone(),
                started_at,
                elapsed_ms,
                status: status.clone(),
                summary: short_summary.clone(),
            },
        );
        snap.runs.truncate(MAX_RUNS_HISTORY);
        let _ = crate::storage::write_json(&path, &*snap);
    }

    // Deliver routine output to the configured destination.
    let ws_str = workspace.display().to_string();
    let delivery_body = format!(
        "[Routine · {} ({})] {}",
        routine.name,
        status,
        short_summary.trim()
    );
    match &routine.delivery {
        DeliveryTarget::TeamRoom => {
            crate::team::record(
                &app,
                &ws_str,
                "say",
                &format!("routine:{}", routine.id),
                &format!("Routine · {}", routine.name),
                &short_summary,
                None,
                None,
                None,
                vec![],
            );
        }
        DeliveryTarget::Toast => {
            crate::desktop::notify_turn(&app, &routine.name, &status);
        }
        DeliveryTarget::Gateway(gw_id) => {
            if let Some(gw) = app.try_state::<crate::gateways::GatewayState>() {
                let _ = gw.send_outbound(gw_id, &delivery_body);
            }
            crate::team::record(
                &app,
                &ws_str,
                "say",
                &format!("routine:{}", routine.id),
                &format!("Routine · {}", routine.name),
                &short_summary,
                None,
                None,
                None,
                vec![],
            );
        }
    }

    let _ = app.emit("automation-changed", ());
    running
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(&routine.id);
}

fn run_provider_once(
    provider: Provider,
    model: &str,
    workspace: &PathBuf,
    prompt: &str,
) -> (String, String) {
    let Some(exe) = provider.resolve() else {
        return ("failed".into(), provider.missing());
    };
    let prompt_file = std::env::temp_dir().join(format!(
        "velum-routine-{}.txt",
        uuid::Uuid::new_v4().simple()
    ));
    if let Err(e) = std::fs::write(&prompt_file, provider.input(prompt)) {
        return ("failed".into(), format!("Could not stage routine prompt: {e}"));
    }
    let options = RunOptions {
        model: model.to_owned(),
        reasoning: String::new(),
    };
    let mut cmd = match crate::providers::exec_command(
        provider,
        &exe,
        "",
        workspace,
        &prompt_file,
        true,
        &options,
    ) {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_file(&prompt_file);
            return ("failed".into(), e);
        }
    };
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_file(&prompt_file);
            return ("failed".into(), format!("Could not launch {}: {e}", provider.label()));
        }
    };
    let stdout = child.stdout.take();
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    if let Some(out) = stdout {
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
    }
    let mut stream = Stream::new(provider);
    let mut acc = String::new();
    let mut final_text: Option<String> = None;
    let mut err: Option<String> = None;
    let deadline = Instant::now() + Duration::from_secs(300);
    loop {
        if Instant::now() >= deadline {
            let _ = child.kill();
            err = Some("Routine timed out after 300s.".into());
            break;
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => {
                for ev in stream.fold_line(&line) {
                    match ev {
                        AgentEvent::AssistantDelta { text } => {
                            if acc.len() < 16_000 {
                                acc.push_str(&text);
                            }
                        }
                        AgentEvent::TurnEnd { status, text, reason } => {
                            if let Some(t) = text {
                                final_text = Some(t);
                            }
                            if status != "completed" {
                                err = reason;
                            }
                        }
                        _ => {}
                    }
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if let Ok(Some(_)) = child.try_wait() {
                    while let Ok(line) = rx.try_recv() {
                        for ev in stream.fold_line(&line) {
                            if let AgentEvent::AssistantDelta { text } = ev {
                                if acc.len() < 16_000 {
                                    acc.push_str(&text);
                                }
                            } else if let AgentEvent::TurnEnd { status, text, reason } = ev {
                                if let Some(t) = text {
                                    final_text = Some(t);
                                }
                                if status != "completed" {
                                    err = reason;
                                }
                            }
                        }
                    }
                    break;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let _ = child.wait();
    let _ = std::fs::remove_file(&prompt_file);
    let body = final_text
        .filter(|t| !t.trim().is_empty())
        .unwrap_or(acc);
    if let Some(e) = err {
        ("failed".into(), if body.trim().is_empty() { e } else { format!("{body}\n\nError: {e}") })
    } else {
        ("completed".into(), body)
    }
}

pub fn setup(app: &AppHandle) {
    let root = crate::paths::config_dir_override()
        .unwrap_or_else(|| app.path().app_config_dir().expect("app config directory"));
    let state = RoutinesState::load(app.clone(), root.join("routines.json"));
    state.start_scheduler();
    app.manage(state);
}

pub fn shutdown(app: &AppHandle) {
    if let Some(state) = app.try_state::<RoutinesState>() {
        state.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_routine_notepad_and_validates_cron() {
        let reply = "All 85 tests passed.\n\n<routine-notepad>\nLast green SHA: abc123\n</routine-notepad>";
        let (clean, note) = extract_notepad_update(reply);
        assert_eq!(clean, "All 85 tests passed.");
        assert_eq!(note.as_deref(), Some("Last green SHA: abc123"));

        let next = compute_next_run("0 9 * * 1-5", 1_700_000_000).unwrap();
        assert!(next > 1_700_000_000);
        assert!(compute_next_run("not-a-cron", 1_700_000_000).is_err());
    }
}
