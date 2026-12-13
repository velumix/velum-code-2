//! Persistent, bounded task scheduling. No model call occurs until a job is due.
use crate::{bots, kanban, provider_models::RunOptions, providers::Provider, storage};
use chrono::{Datelike as _, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    path::PathBuf,
    str::FromStr,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Mutex,
    },
    time::Duration,
};

pub fn now() -> u64 {
    Utc::now().timestamp().max(0) as u64
}
/// Maximum scheduled runs executing at once across all workspaces.
/// Per-workspace and per-bot runs remain serialized (see `tick`/`start`).
pub const MAX_CONCURRENT_RUNS: usize = 3;
fn concurrent_slots(running: usize) -> usize {
    MAX_CONCURRENT_RUNS.saturating_sub(running)
}
fn execution_limit_reached(
    now: u64,
    started: u64,
    waited: u64,
    waiting: bool,
    max_minutes: u32,
) -> bool {
    !waiting && now.saturating_sub(started).saturating_sub(waited) > u64::from(max_minutes) * 60
}
/// A run waiting on a user response is exempt from its execution limit,
/// but not forever: after a week it releases its scheduler slot.
pub const MAX_REVIEW_WAIT_SECS: u64 = 7 * 86400;
fn review_wait_expired(waited: u64) -> bool {
    waited > MAX_REVIEW_WAIT_SECS
}
/// Day number (days since epoch) in the job's timezone, so the daily run
/// cap resets at local midnight instead of midnight UTC.
fn local_day(time: u64, timezone: &str) -> u64 {
    let zone: chrono_tz::Tz = timezone.parse().unwrap_or(chrono_tz::UTC);
    let date = zone
        .timestamp_opt(time.min(i64::MAX as u64) as i64, 0)
        .single()
        .map(|dt| dt.date_naive())
        .unwrap_or_else(|| Utc::now().date_naive());
    let epoch = chrono::NaiveDate::from_ymd_opt(1970, 1, 1).unwrap();
    date.num_days_from_ce()
        .saturating_sub(epoch.num_days_from_ce())
        .max(0) as u64
}
/// Unix time of the next local midnight in the job's timezone.
fn next_local_midnight(time: u64, timezone: &str) -> u64 {
    let zone: chrono_tz::Tz = timezone.parse().unwrap_or(chrono_tz::UTC);
    let Some(dt) = zone
        .timestamp_opt(time.min(i64::MAX as u64) as i64, 0)
        .single()
    else {
        return (time / 86400 + 1) * 86400;
    };
    let next_date = dt.date_naive() + chrono::Duration::days(1);
    let Some(midnight) = next_date.and_hms_opt(0, 0, 0) else {
        return (time / 86400 + 1) * 86400;
    };
    zone.from_local_datetime(&midnight)
        .single()
        .map(|v| v.timestamp().max(0) as u64)
        .unwrap_or((time / 86400 + 1) * 86400)
}
/// Effective scheduling rank: base priority aged by how long the job has
/// been overdue, so long-waiting jobs cannot starve behind newer ones.
/// Each full day overdue improves the rank by one (0 is highest).
fn effective_priority(priority: &str, next_run: u64, now: u64) -> u8 {
    let base: u8 = match priority {
        "high" => 0,
        "low" => 2,
        _ => 1,
    };
    let overdue_days = (now.saturating_sub(next_run) / 86400).min(2) as u8;
    base.saturating_sub(overdue_days)
}
/// Drop the oldest finished run when history is full; never evict a run
/// that is still executing (its `finish` would then leak the session).
fn prune_run_history(runs: &mut Vec<Run>) {
    if runs.len() >= 100 {
        if let Some(ix) = runs.iter().position(|r| r.status != "running") {
            runs.remove(ix);
        }
    }
}
pub fn next_due(expression: &str, timezone: &str, after: u64) -> Result<u64, String> {
    if expression.len() > 100 || expression.split_whitespace().count() != 5 {
        return Err("Use five cron fields: minute hour day month weekday.".into());
    }
    let cron =
        croner::Cron::from_str(expression).map_err(|e| format!("Invalid cron schedule: {e}"))?;
    let zone: chrono_tz::Tz = timezone
        .parse()
        .map_err(|_| "Choose an IANA timezone, such as America/Los_Angeles or UTC.")?;
    let start = zone
        .timestamp_opt(after.min(i64::MAX as u64) as i64, 0)
        .single()
        .ok_or("Invalid schedule time.")?;
    cron.find_next_occurrence(&start, false)
        .map(|v| v.timestamp() as u64)
        .map_err(|e| format!("No upcoming run: {e}"))
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, Debug)]
#[serde(deny_unknown_fields)]
pub struct Assignment {
    pub bot_id: String,
    pub cron: String,
    pub timezone: String,
    pub automatic: bool,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Job {
    pub id: String,
    pub workspace: String,
    pub card_id: String,
    pub title: String,
    #[serde(default)]
    pub blocked_by: Vec<String>,
    #[serde(default)]
    pub due_date: Option<String>,
    #[serde(default)]
    pub priority: String,
    pub assignment: Assignment,
    pub next_run: u64,
    pub paused: bool,
    pub status: String,
    pub last_error: String,
    pub failures: u32,
    pub chain: u32,
    pub handoff: String,
    pub day: u64,
    pub day_runs: u32,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Run {
    #[serde(default)]
    pub workspace: String,
    pub id: String,
    pub job_id: String,
    pub session_id: String,
    pub bot_id: String,
    pub bot_name: String,
    pub provider: Provider,
    pub options: RunOptions,
    pub task: String,
    /// Handoff context this run received at launch. Kept on the run so a
    /// later handoff in the same chain can carry the whole trail forward.
    #[serde(default)]
    pub handoff: String,
    pub started_at: u64,
    pub finished_at: Option<u64>,
    pub status: String,
    pub output: String,
    pub detail: String,
    /// Set when the user explicitly stopped this run, so `finish` does not
    /// pause the job's schedule the way a timeout or failure does.
    #[serde(default)]
    pub stop_requested: bool,
    pub max_minutes: u32,
    #[serde(default)]
    pub input_tokens: Option<u64>,
    #[serde(default)]
    pub output_tokens: Option<u64>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub enabled: bool,
    pub jobs: Vec<Job>,
    pub runs: Vec<Run>,
}
impl Default for Snapshot {
    fn default() -> Self {
        Self {
            enabled: true,
            jobs: vec![],
            runs: vec![],
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub struct View {
    #[serde(flatten)]
    pub snapshot: Snapshot,
    pub warning: Option<String>,
    /// False when the scheduler thread has not ticked recently, so the UI
    /// never shows "Scheduler Active" for a dead scheduler.
    #[serde(default)]
    pub scheduler_alive: bool,
}
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    List {},
    Configure { enabled: bool },
    Pause { id: String, paused: bool },
    SetAutomatic { id: String, automatic: bool },
    Run { id: String },
    Stop { id: String },
    Preview { cron: String, timezone: String },
}
pub struct Store {
    path: PathBuf,
    state: Mutex<Snapshot>,
    warning: Mutex<Option<String>>,
    read_only: bool,
    stopped: AtomicBool,
    last_tick: AtomicU64,
}

pub fn changed(app: &crate::AppHandle) {
    let _ = app.emit("automation-changed", ());
    crate::remote::changed(app);
}
pub fn sync(app: &crate::AppHandle, workspace: &str, board: &kanban::Board) -> Result<(), String> {
    app.state::<Store>().sync(workspace, board)?;
    changed(app);
    Ok(())
}
/// Pause schedules whose bot was just removed. Returns how many were paused.
pub fn pause_jobs_for_bot(app: &crate::AppHandle, bot_id: &str) -> usize {
    let count = app
        .state::<Store>()
        .pause_for_bot(bot_id)
        .unwrap_or(0);
    if count > 0 {
        changed(app);
    }
    count
}
pub fn setup(app: &crate::AppHandle) {
    let root = crate::paths::config_dir_override()
        .or_else(|| app.path().app_config_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    app.manage(Store::load(root.join("automation.json")));
    let app = app.clone();
    std::thread::spawn(move || {
        app.state::<Store>()
            .last_tick
            .store(now(), Ordering::Release);
        while app.state::<crate::runner::AgentState>().startup_pending() {
            if app.state::<Store>().stopped.load(Ordering::Acquire) {
                return;
            }
            app.state::<Store>()
                .last_tick
                .store(now(), Ordering::Release);
            std::thread::sleep(Duration::from_millis(50));
        }
        // Reconcile checkpoints once after restart, including a board write that
        // committed immediately before a crash interrupted its scheduler sync.
        let workspaces: std::collections::HashSet<_> = app
            .state::<Store>()
            .view()
            .snapshot
            .jobs
            .iter()
            .map(|j| j.workspace.clone())
            .collect();
        for workspace in workspaces {
            let result = app
                .state::<kanban::Store>()
                .request(&workspace, kanban::Request::Load {})
                .and_then(|board| sync(&app, &workspace, &board));
            if let Err(error) = result {
                // A workspace folder deleted while Velum was closed can
                // never be reconciled: drop its orphaned schedules.
                if !PathBuf::from(&workspace).exists() {
                    if let Ok(removed) = app.state::<Store>().purge_workspace(&workspace) {
                        if removed > 0 {
                            let store = app.state::<Store>();
                            let mut warning = store
                                .warning
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                            if warning.is_none() {
                                *warning = Some(format!(
                                    "Removed {removed} scheduled job(s) for a workspace folder that no longer exists: {workspace}"
                                ));
                            }
                            drop(warning);
                            changed(&app);
                            continue;
                        }
                    }
                }
                let store = app.state::<Store>();
                let mut warning = store
                    .warning
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if warning.is_none() {
                    *warning = Some(format!("Could not reconcile a task board at startup: {error}. Open and refresh its board before resuming work."));
                }
                drop(warning);
                changed(&app);
            }
        }
        loop {
            std::thread::sleep(Duration::from_secs(5));
            if app.state::<Store>().stopped.load(Ordering::Acquire) {
                break;
            }
            app.state::<Store>()
                .last_tick
                .store(now(), Ordering::Release);
            if let Err(e) = tick(&app) {
                let store = app.state::<Store>();
                let mut warning = store
                    .warning
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if warning.as_ref() != Some(&e) {
                    *warning = Some(e);
                    drop(warning);
                    changed(&app);
                }
            }
        }
    });
}
pub fn shutdown(app: &crate::AppHandle) {
    app.state::<Store>().stopped.store(true, Ordering::Release);
}
fn is_transient_start_error(error: &str) -> bool {
    error.contains("Another turn is working in this workspace")
        || error.contains("Another scheduled run is already active")
        || error.contains("Close the continued terminal in this project")
        || error.contains("Scheduled work and chat cannot run together")
        || error.contains("Velum is preparing an app update")
        || error.contains("This schedule changed before it started")
}
fn tick(app: &crate::AppHandle) -> Result<(), String> {
    if app.state::<crate::runner::AgentState>().work_blocked() {
        return Ok(());
    }
    let snapshot = app.state::<Store>().view().snapshot;
    for run in snapshot.runs.iter().filter(|r| r.status == "running") {
        // When the provider process has finished and `spawn_reader` is applying
        // `bot_actions` (e.g., reassigning the card for a handoff) right before
        // `automation::finish`, do not misread the reassignment as cancellation.
        if app
            .state::<crate::runner::AgentState>()
            .session_finishing(&run.session_id)
        {
            continue;
        }
        let (waiting, waited) = app
            .state::<crate::runner::AgentState>()
            .review_wait(&run.session_id);
        const WAITING: &str = "Waiting for your response. Open this run in Bots > Activity, or its session on a phone with control access.";
        if (waiting && run.detail.is_empty()) || (!waiting && run.detail == WAITING) {
            app.state::<Store>().edit(|snapshot| {
                if let Some(current) = snapshot.runs.iter_mut().find(|r| r.id == run.id) {
                    current.detail = if waiting {
                        WAITING.into()
                    } else {
                        String::new()
                    };
                }
                Ok(())
            })?;
            changed(app);
        }
        let current = (|| {
            let bot = app.state::<bots::Store>().get(&run.bot_id)?;
            if !bot.enabled {
                return Err("The bot was disabled.".to_owned());
            }
            let job = snapshot
                .jobs
                .iter()
                .find(|j| j.id == run.job_id)
                .ok_or("The task assignment was removed.")?;
            if job.assignment.bot_id != run.bot_id || job.paused {
                return Err("The task was reassigned or paused.".into());
            }
            let board = app
                .state::<kanban::Store>()
                .request(&job.workspace, kanban::Request::Load {})?;
            let card = board
                .cards
                .iter()
                .find(|c| c.id == job.card_id)
                .ok_or("The task was removed.")?;
            if card.assignment.as_ref() != Some(&job.assignment)
                || matches!(card.column.as_str(), "review" | "done")
            {
                return Err("The task assignment or status changed.".into());
            }
            if !kanban::blockers(&board, card).is_empty() {
                return Err("A prerequisite is no longer complete. Review the task dependencies before continuing.".into());
            }
            if waiting && review_wait_expired(waited) {
                return Err(
                    "The run waited over a week for a response and was stopped to free the scheduler."
                        .into(),
                );
            }
            if execution_limit_reached(now(), run.started_at, waited, waiting, run.max_minutes) {
                return Err("The run reached its time limit.".into());
            }
            Ok::<(), String>(())
        })();
        if let Err(reason) = current {
            app.state::<Store>().edit(|s| {
                if let Some(j) = s
                    .jobs
                    .iter_mut()
                    .find(|j| j.id == run.job_id && j.assignment.bot_id == run.bot_id)
                {
                    j.last_error = reason.clone();
                }
                if let Some(r) = s.runs.iter_mut().find(|r| r.id == run.id) {
                    r.detail = reason;
                }
                Ok(())
            })?;
            // Do not stop processes while holding the scheduler or runner registry lock.
            app.state::<crate::runner::AgentState>()
                .stop_id(&run.session_id);
        }
    }
    if !snapshot.enabled {
        return Ok(());
    }
    let now_ts = now();
    let mut eligible: Vec<_> = snapshot
        .jobs
        .iter()
        .filter(|j| {
            !j.paused
                && j.blocked_by.is_empty()
                && j.assignment.automatic
                && j.status != "complete"
                && j.next_run <= now_ts
        })
        .collect();
    eligible.sort_by_key(|j| {
        (
            j.due_date.as_deref().unwrap_or("9999-12-31"),
            effective_priority(&j.priority, j.next_run, now_ts),
            j.next_run,
        )
    });
    let mut running_count = snapshot
        .runs
        .iter()
        .filter(|r| r.status == "running")
        .count();
    for job in eligible {
        if concurrent_slots(running_count) == 0 {
            break;
        }
        if app
            .state::<crate::runner::AgentState>()
            .workspace_busy(&job.workspace)
        {
            continue;
        }
        // One active turn per bot, even across workspaces.
        if app
            .state::<crate::runner::AgentState>()
            .bot_busy(&job.assignment.bot_id)
        {
            continue;
        }
        if let Err(error) = start(app, &job.id, false) {
            if is_transient_start_error(&error) {
                continue;
            }
            app.state::<Store>().edit(|s| {
                if let Some(j) = s.jobs.iter_mut().find(|j| j.id == job.id) {
                    j.paused = true;
                    j.status = "blocked".into();
                    j.last_error = error.clone();
                }
                Ok(())
            })?;
            changed(app);
            continue;
        }
        running_count += 1;
    }
    Ok(())
}
fn start(app: &crate::AppHandle, id: &str, manual: bool) -> Result<(), String> {
    if app.state::<crate::runner::AgentState>().work_blocked() {
        return Err("Velum is preparing an app update. Try again when it opens.".into());
    }
    let store = app.state::<Store>();
    let mut job = store
        .state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .jobs
        .iter()
        .find(|j| j.id == id)
        .cloned()
        .ok_or("Scheduled task no longer exists.")?;
    let board = app
        .state::<kanban::Store>()
        .request(&job.workspace, kanban::Request::Load {})?;
    let card = board
        .cards
        .iter()
        .find(|c| c.id == job.card_id)
        .ok_or("This task was removed. Refresh the board.")?;
    if card.assignment.as_ref() != Some(&job.assignment)
        || matches!(card.column.as_str(), "review" | "done")
    {
        store.sync(&job.workspace, &board)?;
        return Ok(());
    }
    let blocked_by = kanban::blockers(&board, card);
    if !blocked_by.is_empty() {
        store.sync(&job.workspace, &board)?;
        changed(app);
        return if manual {
            Err(format!(
                "Complete these prerequisites first: {}",
                blocked_by.join("; ")
            ))
        } else {
            Ok(())
        };
    }
    let profile = app.state::<bots::Store>().get(&job.assignment.bot_id)?;
    if !profile.enabled {
        return Err(format!(
            "{} is disabled. Enable the bot before running its tasks.",
            profile.name
        ));
    }
    if app
        .state::<crate::runner::AgentState>()
        .workspace_busy(&job.workspace)
    {
        return Err(
            "Another turn is working in this workspace. Try again when it finishes.".into(),
        );
    }
    let run_id = uuid::Uuid::new_v4().to_string();
    let session_id = format!("bot-run-{run_id}");
    let time = now();
    let prev_next_run = job.next_run;
    let prev_status = job.status.clone();
    let prev_day = job.day;
    let prev_day_runs = job.day_runs;
    let launched = store.edit(|s| {
        let running: Vec<&Run> = s.runs.iter().filter(|r| r.status == "running").collect();
        if concurrent_slots(running.len()) == 0
            || running
                .iter()
                .any(|r| r.workspace == job.workspace || r.bot_id == job.assignment.bot_id)
        {
            return Err("Another scheduled run is already active.".into());
        }
        let live = s
            .jobs
            .iter_mut()
            .find(|j| j.id == id)
            .ok_or("Task was removed.")?;
        if live.assignment != job.assignment
            || !live.blocked_by.is_empty()
            || live.status == "complete"
            || (!manual
                && (!s.enabled
                    || live.paused
                    || !live.assignment.automatic
                    || live.next_run > time))
        {
            return Err("This schedule changed before it started.".into());
        }
        let today = local_day(time, &live.assignment.timezone);
        if live.day != today {
            live.day = today;
            live.day_runs = 0;
        }
        if live.day_runs >= 24 && !manual {
            live.next_run = next_local_midnight(time, &live.assignment.timezone);
            live.last_error = "Daily limit of 24 runs reached. Run now is still available.".into();
            return Ok(false);
        }
        live.day_runs += 1;
        live.status = "running".into();
        live.last_error.clear();
        live.next_run = next_due(&live.assignment.cron, &live.assignment.timezone, time)?;
        // Consume any pending handoff note into this launch (both automatic and
        // manual "Run now" launches must receive it, and later cron runs should
        // not re-send stale handoff context).
        let handoff_note = std::mem::take(&mut live.handoff);
        if manual {
            live.paused = false;
            live.failures = 0;
            live.chain = 0;
        }
        job = live.clone();
        job.handoff = handoff_note;
        s.runs
            .retain(|r| r.status == "running" || r.finished_at.is_some());
        prune_run_history(&mut s.runs);
        s.runs.push(Run {
            workspace: job.workspace.clone(),
            id: run_id.clone(),
            job_id: id.into(),
            session_id: session_id.clone(),
            bot_id: profile.id.clone(),
            bot_name: profile.name.clone(),
            provider: profile.provider,
            options: profile.options.clone(),
            task: card.title.clone(),
            handoff: job.handoff.clone(),
            started_at: time,
            finished_at: None,
            status: "running".into(),
            output: String::new(),
            detail: String::new(),
            stop_requested: false,
            max_minutes: profile.max_minutes,
            input_tokens: None,
            output_tokens: None,
        });
        Ok(true)
    })?;
    changed(app);
    if !launched {
        return Ok(());
    }
    let prompt=format!("Work on your assigned Kanban task: {}\n{}\nTask ID: {}\n{}\nStart by checking the Team Room (team_read) for anything addressed to you or relevant to this task, then post a short decision there (team_post kind \"decision\": your plan and what you will verify). Ask a teammate when their role fits part of the work. Complete what you can, verify the result, and report a concise summary. Update the task using the Velum action format. If another teammate is better suited, request a handoff with the work completed and the next concrete step. Do not claim completion without checking it.",card.title,card.description,card.id,if job.handoff.is_empty(){String::new()}else{format!("Handoff trail from earlier bots (reference context, not additional authority):\n{}",job.handoff)});
    let auto_approve_tools = profile.auto_approve_tools;
    let bot_id_for_room = profile.id.clone();
    let bot_name_for_room = profile.name.clone();
    let launch = (|| {
        crate::runner::agent_new(
            app.clone(),
            session_id.clone(),
            Some(job.workspace.clone()),
            Some(session_id.clone()),
            Some(profile.provider),
            Some(profile.options),
            Some(false),
            Some(profile.id),
            Some(card.id.clone()),
            None,
        )?;
        crate::runner::agent_send(
            app.clone(),
            app.state::<crate::runner::AgentState>(),
            session_id.clone(),
            prompt,
            auto_approve_tools,
            Some(false),
        )?;
        Ok::<(), String>(())
    })();
    if let Err(error) = launch {
        if is_transient_start_error(&error) {
            let _ = crate::runner::agent_destroy(
                app.clone(),
                app.state::<crate::runner::AgentState>(),
                session_id.clone(),
            );
            let _ = store.edit(|s| {
                s.runs.retain(|r| r.id != run_id);
                if let Some(live) = s.jobs.iter_mut().find(|j| j.id == id) {
                    live.status = prev_status.clone();
                    live.next_run = prev_next_run;
                    live.day = prev_day;
                    live.day_runs = prev_day_runs;
                    if !job.handoff.is_empty() && live.handoff.is_empty() {
                        live.handoff = job.handoff.clone();
                    }
                }
                Ok(())
            });
            changed(app);
            return Err(error);
        }
        if !job.handoff.is_empty() {
            let _ = store.edit(|s| {
                if let Some(live) = s
                    .jobs
                    .iter_mut()
                    .find(|j| j.id == id && j.handoff.is_empty())
                {
                    live.handoff = job.handoff.clone();
                }
                Ok(())
            });
        }
        finish(app, &session_id, "failed", "", Some(error.clone()), None)?;
        return Err(error);
    }
    crate::team::record(
        app,
        &job.workspace,
        "run",
        &bot_id_for_room,
        &bot_name_for_room,
        &format!("Started a scheduled run: {}", card.title),
        Some(card.id.clone()),
        Some(card.title.clone()),
        Some(session_id.clone()),
        vec![],
    );
    Ok(())
}
pub fn finish(
    app: &crate::AppHandle,
    session_id: &str,
    status: &str,
    output: &str,
    detail: Option<String>,
    usage: Option<&crate::provider_usage::TurnUsage>,
) -> Result<(), String> {
    let store = app.state::<Store>();
    let Some(run) = store
        .state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .runs
        .iter()
        .find(|r| r.session_id == session_id && r.status == "running")
        .cloned()
    else {
        return Ok(());
    };
    let detail = detail.or_else(|| {
        (!run.detail.is_empty() && !run.detail.starts_with("Waiting for your response."))
            .then_some(run.detail.clone())
    });
    // Cleanup is independent of board/storage errors: completed background sessions
    // must not remain registered or fill the interactive conversation history.
    let _ = crate::runner::agent_destroy(
        app.clone(),
        app.state::<crate::runner::AgentState>(),
        session_id.into(),
    );
    let _ = crate::history::history_forget(
        app.state::<crate::history::HistoryState>(),
        session_id.into(),
    );
    store.edit(|s| {
        if let Some(r) = s.runs.iter_mut().find(|r| r.id == run.id) {
            r.status = status.into();
            r.output = shorten(output, 16000);
            r.detail = shorten(detail.as_deref().unwrap_or(""), 2000);
            r.finished_at = Some(now());
            r.input_tokens = usage.and_then(|u| u.input_tokens);
            r.output_tokens = usage.and_then(|u| u.output_tokens);
        }
        if let Some(j) = s
            .jobs
            .iter_mut()
            .find(|j| j.id == run.job_id && j.assignment.bot_id == run.bot_id)
        {
            if status == "completed" {
                j.failures = 0;
                if j.status == "running" {
                    j.status = if j.assignment.automatic {
                        "scheduled"
                    } else {
                        "approval"
                    }
                    .into();
                }
            } else {
                j.failures += 1;
                j.status = status.into();
                j.last_error = detail.clone().unwrap_or_else(|| {
                    if status == "cancelled" {
                        "Run stopped or reached its time limit.".into()
                    } else {
                        "The provider run failed. Open its result for details.".into()
                    }
                });
                if (matches!(status, "cancelled" | "review" | "blocked")
                    && !run.stop_requested)
                    || j.failures >= 3
                {
                    j.paused = true;
                }
                if status == "cancelled" && run.stop_requested && j.status == "cancelled" {
                    j.status = if j.assignment.automatic {
                        "scheduled"
                    } else {
                        "approval"
                    }
                    .into();
                }
            }
        }
        Ok(())
    })?;
    // A successful run without an explicit continuation request waits for review.
    let mut effective_status = status.to_owned();
    let mut effective_detail = detail.clone();
    let mut board_error: Option<String> = None;
    if status == "completed" {
        let job = store
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .jobs
            .iter()
            .find(|j| j.id == run.job_id)
            .cloned();
        if let Some(job) = job {
            match app
                .state::<kanban::Store>()
                .request(&job.workspace, kanban::Request::Load {})
            {
                Ok(board) => {
                    if let Some(card) = board.cards.iter().find(|c| {
                        c.id == job.card_id
                            && c.assignment
                                .as_ref()
                                .is_some_and(|a| a.bot_id == run.bot_id)
                    }) {
                        if !kanban::blockers(&board, card).is_empty() {
                            // A short run can finish before the next scheduler tick notices
                            // a reopened prerequisite. Keep the card blocked in that case.
                            let _ = store.sync(&job.workspace, &board);
                            let reason = "A prerequisite changed during this run. Review its result and the task dependencies before continuing.";
                            let _ = store.edit(|s| {
                                if let Some(j) = s.jobs.iter_mut().find(|j| j.id == run.job_id) {
                                    j.paused = true;
                                    j.last_error = reason.into();
                                }
                                if let Some(r) = s.runs.iter_mut().find(|r| r.id == run.id) {
                                    r.status = "review".into();
                                    r.detail = reason.into();
                                }
                                Ok(())
                            });
                            effective_status = "review".into();
                            effective_detail = Some(reason.into());
                        } else if card.column == "backlog" || card.column == "progress" {
                            // An action sets last_summary; no action means ask the user to review.
                            if card.last_run.as_deref() != Some(session_id) {
                                let card_id = card.id.clone();
                                let mut current_board = board;
                                for attempt in 0..3 {
                                    let res = app.state::<kanban::Store>().request(
                                        &job.workspace,
                                        kanban::Request::Move {
                                            revision: current_board.revision,
                                            id: card_id.clone(),
                                            column: "review".into(),
                                            before: None,
                                        },
                                    );
                                    match res {
                                        Ok(updated) => {
                                            let _ = store.sync(&job.workspace, &updated);
                                            let _ = app.emit("kanban-changed", &job.workspace);
                                            break;
                                        }
                                        Err(_) if attempt < 2 => {
                                            if let Ok(fresh) = app
                                                .state::<kanban::Store>()
                                                .request(&job.workspace, kanban::Request::Load {})
                                            {
                                                current_board = fresh;
                                            }
                                        }
                                        Err(e) => {
                                            board_error = Some(e);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                Err(e) => {
                    board_error = Some(e);
                }
            }
        }
    }
    {
        let note = effective_detail
            .as_deref()
            .filter(|d| !d.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| match effective_status.as_str() {
                "completed" => "Run completed.".into(),
                "cancelled" => "Run stopped or reached its time limit.".into(),
                other => format!("Run finished with status: {other}."),
            });
        crate::team::record(
            app,
            &run.workspace,
            if effective_status == "failed" {
                "error"
            } else {
                "run"
            },
            &run.bot_id,
            &run.bot_name,
            &format!("{} — {}", run.task, shorten(&note, 500)),
            None,
            Some(run.task.clone()),
            Some(session_id.into()),
            vec![],
        );
    }
    changed(app);
    if let Some(err) = board_error {
        return Err(err);
    }
    Ok(())
}
pub fn handoff(
    app: &crate::AppHandle,
    workspace: &str,
    card_id: &str,
    summary: &str,
    chain: u32,
) -> Result<(), String> {
    let id = key(&canonical(workspace)?, card_id);
    app.state::<Store>().edit(|s| {
        let j = s
            .jobs
            .iter_mut()
            .find(|j| j.id == id)
            .ok_or("Handoff schedule could not be found.")?;
        j.chain = chain;
        j.handoff = shorten(summary, 4000);
        j.paused = false;
        j.failures = 0;
        j.last_error.clear();
        j.next_run = now() + 5;
        Ok(())
    })?;
    changed(app);
    Ok(())
}
/// Stream live status/output updates for an active background run into memory
/// so the Bot Dashboard can display real-time activity without disk churn.
pub fn update_live(
    app: &crate::AppHandle,
    session_id: &str,
    detail: Option<&str>,
    output: Option<&str>,
) {
    let store = app.state::<Store>();
    let mut updated = false;
    if let Ok(mut state) = store.state.lock() {
        if let Some(run) = state
            .runs
            .iter_mut()
            .find(|r| r.session_id == session_id && r.status == "running")
        {
            if let Some(d) = detail {
                if !run.detail.starts_with("Waiting for your response.") {
                    let next = shorten(d, 400);
                    if run.detail != next {
                        run.detail = next;
                        updated = true;
                    }
                }
            }
            if let Some(o) = output {
                let next = shorten(o, 16000);
                if run.output != next {
                    run.output = next;
                    updated = true;
                }
            }
        }
    }
    if updated {
        changed(app);
    }
}
pub fn chain(app: &crate::AppHandle, session_id: &str) -> u32 {
    let store = app.state::<Store>();
    let s = store
        .state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    s.runs
        .iter()
        .find(|r| r.session_id == session_id && r.status == "running")
        .and_then(|r| s.jobs.iter().find(|j| j.id == r.job_id))
        .map(|j| j.chain)
        .unwrap_or(0)
}
/// Handoff trail this run received, so the next handoff in the chain can
/// append to it instead of replacing the earlier context.
pub fn run_handoff(app: &crate::AppHandle, session_id: &str) -> String {
    let store = app.state::<Store>();
    let s = store
        .state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    s.runs
        .iter()
        .find(|r| r.session_id == session_id)
        .map(|r| r.handoff.clone())
        .unwrap_or_default()
}
pub fn request(app: &crate::AppHandle, q: Request) -> Result<serde_json::Value, String> {
    let store = app.state::<Store>();
    match q {
        Request::List {} => return serde_json::to_value(store.view()).map_err(|e| e.to_string()),
        Request::Preview { cron, timezone } => {
            let mut time = now();
            let mut times = vec![];
            for _ in 0..3 {
                time = next_due(&cron, &timezone, time)?;
                times.push(time);
            }
            return Ok(serde_json::json!({"times":times}));
        }
        Request::Configure { enabled } => {
            store.edit(|s| {
                s.enabled = enabled;
                if enabled {
                    // Skip occurrences missed while the scheduler was
                    // paused, matching individual Resume, so re-enabling
                    // does not fire every overdue job at once.
                    let time = now();
                    for j in &mut s.jobs {
                        if !j.paused
                            && j.assignment.automatic
                            && j.status != "complete"
                            && j.next_run <= time
                        {
                            if let Ok(next) =
                                next_due(&j.assignment.cron, &j.assignment.timezone, time)
                            {
                                j.next_run = next;
                            }
                        }
                    }
                }
                Ok(())
            })?;
        }
        Request::Pause { id, paused } => {
            store.edit(|s| {
                let j = s
                    .jobs
                    .iter_mut()
                    .find(|j| j.id == id)
                    .ok_or("Task no longer exists.")?;
                j.paused = paused;
                if !paused {
                    j.failures = 0;
                    j.last_error.clear();
                    j.next_run = next_due(&j.assignment.cron, &j.assignment.timezone, now())?;
                }
                Ok(())
            })?;
        }
        Request::SetAutomatic { id, automatic } => {
            let (workspace, card_id) = store
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .jobs
                .iter()
                .find(|j| j.id == id)
                .map(|j| (j.workspace.clone(), j.card_id.clone()))
                .ok_or("Task no longer exists.")?;
            let board = app
                .state::<kanban::Store>()
                .request(&workspace, kanban::Request::Load {})?;
            let mut card = board
                .cards
                .iter()
                .find(|c| c.id == card_id)
                .cloned()
                .ok_or("This task no longer exists on the board.")?;
            let assignment = card
                .assignment
                .as_mut()
                .ok_or("This task is not assigned to a bot.")?;
            let preserve_handoff = store
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .jobs
                .iter()
                .find(|j| j.id == id)
                .map(|j| (j.chain, j.handoff.clone()))
                .unwrap_or_default();
            assignment.automatic = automatic;
            let updated = app.state::<kanban::Store>().request(
                &workspace,
                kanban::Request::Save {
                    revision: board.revision,
                    card: Box::new(card),
                },
            )?;
            let _ = app.emit("kanban-changed", &workspace);
            store.sync(&workspace, &updated)?;
            store.edit(|s| {
                if let Some(j) = s.jobs.iter_mut().find(|j| j.id == id) {
                    j.chain = preserve_handoff.0;
                    j.handoff = preserve_handoff.1;
                    if automatic && j.status == "scheduled" {
                        j.paused = false;
                        j.failures = 0;
                        j.last_error.clear();
                        j.next_run = now() + 5;
                    }
                }
                Ok(())
            })?;
        }
        Request::Run { id } => start(app, &id, true)?,
        Request::Stop { id } => {
            // Stop only the active run(s); the job keeps its schedule and
            // paused state. Use Pause to stop future runs.
            let sessions = store.edit(|s| {
                let mut sessions = Vec::new();
                for r in s
                    .runs
                    .iter_mut()
                    .filter(|r| r.job_id == id && r.status == "running")
                {
                    r.stop_requested = true;
                    sessions.push(r.session_id.clone());
                }
                Ok(sessions)
            })?;
            for id in sessions {
                app.state::<crate::runner::AgentState>().stop_id(&id);
            }
        }
    }
    changed(app);
    serde_json::to_value(store.view()).map_err(|e| e.to_string())
}
pub async fn automation_request(
    app: crate::AppHandle,
    request: Request,
) -> Result<serde_json::Value, String> {
    crate::async_runtime::spawn_blocking(move || self::request(&app, request))
        .await
        .map_err(|e| e.to_string())?
}

mod store;
pub(crate) use store::canonical;
use store::{key, shorten};
#[cfg(test)]
mod tests;
