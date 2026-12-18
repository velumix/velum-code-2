//! Autonomous Velum Beads Convoy Runner — multi-agent DAG execution over
//! isolated git worktrees.
//!
//! Schedules ready dependency-free Beads tasks across up to 8 concurrent
//! provider workers, optionally provisioning an isolated git worktree per bead
//! (`.beads/worktrees/<bead_id>` on `velum/bead-<bead_id>`, stacked on the
//! committed branches of its `Blocks` predecessors), pinning Gas Town
//! hooks with real branch/worktree paths, streaming live telemetry over
//! `beads-convoy-changed`, and unlocking downstream waves as predecessors close.

use crate::app_handle::AppHandle;
use crate::beads::{self, Bead, BeadKind, BeadStatus, DepKind};
use crate::beads_policy::{self, BeadsPolicyState, BeadsTriadConfig, TriadRole};
use crate::events::AgentEvent;
use crate::provider_events::Stream;
use crate::provider_models::RunOptions;
use crate::providers::Provider;
use crate::worktrees;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const MAX_PARALLEL_WORKERS: usize = 8;
pub const DEFAULT_PARALLEL_WORKERS: usize = 4;
const CONVOY_THREAD_STACK_BYTES: usize = 2 * 1024 * 1024;
mod dispatch;
pub use dispatch::enqueue;

fn spawn_convoy_thread(name: impl Into<String>, f: impl FnOnce() + Send + 'static) {
    let name = name.into();
    let _ = std::thread::Builder::new()
        .name(name)
        .stack_size(CONVOY_THREAD_STACK_BYTES)
        .spawn(f);
}

fn notify_wake(wake: &(Mutex<u64>, Condvar)) {
    let (lock, cvar) = wake;
    if let Ok(mut seq) = lock.lock() {
        *seq = seq.wrapping_add(1);
    }
    cvar.notify_all();
}

fn wait_wake(wake: &(Mutex<u64>, Condvar), seen: &mut u64, timeout: Duration) {
    let (lock, cvar) = wake;
    if let Ok(guard) = lock.lock() {
        if *guard != *seen {
            *seen = *guard;
            return;
        }
        if let Ok((guard, _)) = cvar.wait_timeout(guard, timeout) {
            *seen = *guard;
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConvoyStartRequest {
    pub workspace: String,
    #[serde(default)]
    pub convoy_id: Option<String>,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub options: RunOptions,
    #[serde(default)]
    pub max_parallel: usize,
    #[serde(default)]
    pub isolate_worktrees: bool,
    #[serde(default)]
    pub auto_close: bool,
    /// When `true` (or `None` with empty/`"triad"` provider), routes each bead
    /// per Triad rules (Muse orchestrator, Antigravity workhorse, Codex assets/hard choices).
    #[serde(default)]
    pub triad_routing: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DagNodeView {
    pub id: String,
    pub title: String,
    pub status: String,
    pub kind: String,
    pub priority: u8,
    pub assignee: Option<String>,
    pub blockers: Vec<String>,
    #[serde(default)]
    pub routed_provider: String,
    #[serde(default)]
    pub routed_role: String,
    #[serde(default)]
    pub routed_reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DagWaveView {
    pub wave: usize,
    pub nodes: Vec<DagNodeView>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConvoyWorkerView {
    pub bead_id: String,
    pub title: String,
    pub agent_id: String,
    pub provider: String,
    #[serde(default)]
    pub role: String,
    pub branch: Option<String>,
    pub worktree_path: Option<String>,
    pub status: String,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub last_line: String,
    pub summary: Option<String>,
    pub error: Option<String>,
    #[serde(default)]
    pub phase: String,
    #[serde(default)]
    pub last_activity_at: String,
    #[serde(default)]
    pub is_silent: bool,
    #[serde(default)]
    pub active_tool: Option<String>,
    #[serde(default)]
    pub active_tool_detail: Option<String>,
    #[serde(default)]
    pub route_reason: String,
    #[serde(default)]
    pub parent_bead_id: Option<String>,
    #[serde(default)]
    pub handoff_kind: Option<String>,
    #[serde(default)]
    pub handed_off_from: Option<String>,
    #[serde(default)]
    pub handed_off_to: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConvoyRunView {
    pub run_id: String,
    pub workspace: String,
    pub convoy_id: Option<String>,
    pub provider: String,
    #[serde(default)]
    pub options: RunOptions,
    #[serde(default)]
    pub triad_routing: bool,
    pub max_parallel: usize,
    pub isolate_worktrees: bool,
    pub auto_close: bool,
    pub status: String,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub completed_count: usize,
    pub failed_count: usize,
    pub active_count: usize,
    #[serde(default)]
    pub escalated_count: usize,
    #[serde(default)]
    pub handed_off_count: usize,
    #[serde(default)]
    pub last_activity_at: String,
    pub workers: Vec<ConvoyWorkerView>,
    pub waves: Vec<DagWaveView>,
}

#[derive(Clone, Debug)]
struct EscalationContext {
    from_agent: String,
    from_provider: String,
    prior_error: Option<String>,
}

struct WorkerDone {
    bead_id: String,
    agent_id: String,
    ok: bool,
    escalated: bool,
}

#[derive(Default)]
struct WorkerActivityUpdate<'a> {
    phase: Option<&'a str>,
    last_line: Option<&'a str>,
    is_silent: Option<bool>,
    active_tool: Option<Option<&'a str>>,
    active_tool_detail: Option<Option<&'a str>>,
    immediate: bool,
}

struct RunRuntime {
    view: ConvoyRunView,
    paused: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    max_parallel: Arc<AtomicUsize>,
    wake: Arc<(Mutex<u64>, Condvar)>,
    inbox_revision: u64,
    extra_beads: HashSet<String>,
    include_all_ready: bool,
    worker_cancels: HashMap<String, Arc<AtomicBool>>,
    active_pids: HashMap<String, u32>,
    temp_prompt_files: HashMap<String, PathBuf>,
    escalated_beads: HashMap<String, EscalationContext>,
}

#[derive(Default)]
pub struct ConvoyRunnerState {
    runs: Arc<Mutex<HashMap<String, RunRuntime>>>,
}

fn terminate_worker_pid(pid: u32) {
    #[cfg(windows)]
    {
        crate::runner::terminate_tree(pid);
    }
    #[cfg(unix)]
    {
        if let Ok(raw_pid) = i32::try_from(pid) {
            unsafe {
                let _ = libc::kill(raw_pid, libc::SIGTERM);
                let _ = libc::kill(raw_pid, libc::SIGKILL);
            }
        }
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = pid;
    }
}

pub fn setup(app: &AppHandle) {
    app.manage(ConvoyRunnerState::default());
}

pub fn shutdown(app: &AppHandle) {
    let state = app.state::<ConvoyRunnerState>();
    let (pids, prompt_files) = {
        let Ok(mut map) = state.runs.lock() else {
            return;
        };
        let mut pids = Vec::new();
        let mut prompt_files = Vec::new();
        for rt in map.values_mut() {
            rt.stop.store(true, Ordering::Relaxed);
            for cancel in rt.worker_cancels.values() {
                cancel.store(true, Ordering::Relaxed);
            }
            notify_wake(&rt.wake);
            pids.extend(rt.active_pids.drain().map(|(_, pid)| pid));
            prompt_files.extend(rt.temp_prompt_files.drain().map(|(_, path)| path));
        }
        (pids, prompt_files)
    };
    for pid in pids {
        terminate_worker_pid(pid);
    }
    for path in prompt_files {
        let _ = std::fs::remove_file(path);
    }
}

fn is_container_kind(kind: &BeadKind) -> bool {
    matches!(kind, BeadKind::Convoy | BeadKind::Epic | BeadKind::Molecule)
}

fn collect_convoy_scope(beads: &[Bead], convoy_id: Option<&str>) -> Option<HashSet<String>> {
    let cid = convoy_id?.trim();
    if cid.is_empty() {
        return None;
    }
    let mut allowed = HashSet::new();
    let mut changed = true;
    while changed {
        changed = false;
        for b in beads {
            if allowed.contains(&b.id) {
                continue;
            }
            let direct_child = b.parent_id.as_deref() == Some(cid)
                || b.deps
                    .iter()
                    .any(|d| d.kind == DepKind::ParentChild && d.target_id == cid);
            let nested_child = b.parent_id.as_deref().is_some_and(|p| allowed.contains(p))
                || b.deps
                    .iter()
                    .any(|d| d.kind == DepKind::ParentChild && allowed.contains(&d.target_id));
            if direct_child || nested_child {
                allowed.insert(b.id.clone());
                changed = true;
            }
        }
    }
    Some(allowed)
}

/// Computes topological execution waves over Beads `Blocks` dependencies so
/// Wave 1 holds immediately runnable roots, Wave 2 holds tasks blocked only by Wave 1, etc.
pub fn compute_dag_waves(beads: &[Bead], convoy_id: Option<&str>) -> Vec<DagWaveView> {
    compute_dag_waves_with_policy(beads, convoy_id, &BeadsTriadConfig::default())
}

/// Computes topological execution waves annotated with each bead's resolved Triad route.
pub fn compute_dag_waves_with_policy(
    beads: &[Bead],
    convoy_id: Option<&str>,
    cfg: &BeadsTriadConfig,
) -> Vec<DagWaveView> {
    let scope = collect_convoy_scope(beads, convoy_id);
    let nodes: Vec<&Bead> = beads
        .iter()
        .filter(|b| !is_container_kind(&b.kind))
        .filter(|b| scope.as_ref().is_none_or(|s| s.contains(&b.id)))
        .collect();
    if nodes.is_empty() {
        return Vec::new();
    }
    let id_set: HashSet<&str> = nodes.iter().map(|b| b.id.as_str()).collect();
    let mut depth: HashMap<&str, usize> = HashMap::new();
    for b in &nodes {
        depth.insert(b.id.as_str(), 0);
    }
    // Relax longest dependency path up to `nodes.len()` times (safe even if external cycle exists).
    for _ in 0..nodes.len() {
        let mut updated = false;
        for b in &nodes {
            let mut max_dep = 0usize;
            for dep in &b.deps {
                if dep.kind == DepKind::Blocks && id_set.contains(dep.target_id.as_str()) {
                    let d = depth.get(dep.target_id.as_str()).copied().unwrap_or(0) + 1;
                    if d > max_dep {
                        max_dep = d;
                    }
                }
            }
            let entry = depth.entry(b.id.as_str()).or_insert(0);
            if max_dep > *entry {
                *entry = max_dep;
                updated = true;
            }
        }
        if !updated {
            break;
        }
    }

    let max_wave = depth.values().copied().max().unwrap_or(0);
    let mut waves = Vec::with_capacity(max_wave + 1);
    for w in 0..=max_wave {
        let mut wave_nodes: Vec<DagNodeView> = nodes
            .iter()
            .filter(|b| depth.get(b.id.as_str()).copied().unwrap_or(0) == w)
            .map(|b| {
                let blockers = b
                    .deps
                    .iter()
                    .filter(|d| d.kind == DepKind::Blocks)
                    .map(|d| d.target_id.clone())
                    .collect();
                let route = beads_policy::resolve_bead_route(
                    b,
                    cfg,
                    &cfg.workhorse_provider,
                    &cfg.workhorse_options,
                );
                DagNodeView {
                    id: b.id.clone(),
                    title: b.title.clone(),
                    status: b.status.as_str().to_owned(),
                    kind: b.kind.as_str().to_owned(),
                    priority: b.priority,
                    assignee: b.assignee.clone(),
                    blockers,
                    routed_provider: route.provider,
                    routed_role: route.role.as_str().to_owned(),
                    routed_reason: route.reason,
                }
            })
            .collect();
        wave_nodes.sort_by(|a, b| a.priority.cmp(&b.priority).then_with(|| a.id.cmp(&b.id)));
        if !wave_nodes.is_empty() {
            waves.push(DagWaveView {
                wave: w + 1,
                nodes: wave_nodes,
            });
        }
    }
    waves
}

pub fn dag_waves_for_workspace(
    workspace: &Path,
    convoy_id: Option<&str>,
) -> Result<Vec<DagWaveView>, String> {
    let all = beads::list_beads(workspace, None, None, None)?;
    Ok(compute_dag_waves(&all, convoy_id))
}

pub fn dag_waves_for_workspace_with_app(
    app: &AppHandle,
    workspace: &Path,
    convoy_id: Option<&str>,
) -> Result<Vec<DagWaveView>, String> {
    let all = beads::list_beads(workspace, None, None, None)?;
    let cfg = beads_policy::current_config(app);
    Ok(compute_dag_waves_with_policy(&all, convoy_id, &cfg))
}

/// Summarizes how much of the configured worker parallelism a convoy's
/// dependency graph can actually use, with actionable warnings for planners.
pub fn parallelism_report(
    waves: &[DagWaveView],
    max_parallel: usize,
    isolate_worktrees: bool,
) -> serde_json::Value {
    let per_wave: Vec<usize> = waves
        .iter()
        .map(|w| w.nodes.iter().filter(|n| n.status != "closed").count())
        .filter(|n| *n > 0)
        .collect();
    let pending: usize = per_wave.iter().sum();
    let widest = per_wave.iter().copied().max().unwrap_or(0);
    let depth = per_wave.len();
    let mut warnings: Vec<String> = Vec::new();
    if !isolate_worktrees && max_parallel <= 1 && pending > 1 {
        warnings.push(
            "Shared-workspace serial mode: only one worker runs at a time. Worktree isolation works on Windows now, so restart with isolate_worktrees=true and max_parallel 4-8; blocked_by already enforces ordering."
                .into(),
        );
    }
    if pending >= 3 && widest <= 1 {
        warnings.push(format!(
            "Serial chain: {pending} pending tasks but at most 1 can run at a time, so {} of {max_parallel} worker slots will sit idle. Keep blocked_by for true data/file dependencies only: after a contract/discovery task, fan out independent tasks (data, server, client, tests) in parallel and join them in one verify task.",
            max_parallel.saturating_sub(1)
        ));
    } else if pending > widest && widest * 2 <= max_parallel && widest > 0 {
        warnings.push(format!(
            "The widest wave has {widest} tasks, so at least {} of {max_parallel} worker slots stay idle. Split large tasks or drop non-essential blocked_by edges to use them.",
            max_parallel - widest
        ));
    }
    serde_json::json!({
        "pending_tasks": pending,
        "widest_wave": widest,
        "critical_path": depth,
        "max_parallel": max_parallel,
        "isolate_worktrees": isolate_worktrees,
        "warnings": warnings,
    })
}

fn clean_workspace_path(path: &str) -> String {
    let mut normalized = path.trim().replace('\\', "/");
    if let Some(rest) = normalized.strip_prefix("//?/UNC/") {
        normalized = format!("//{rest}");
    } else if let Some(rest) = normalized.strip_prefix("//?/") {
        normalized = rest.to_owned();
    }
    while normalized.len() > 1 && normalized.ends_with('/') {
        normalized.pop();
    }
    normalized
}

/// Canonical workspace key for convoy lookup and cross-event workspace matching.
/// Strips Windows extended-length prefixes (`\\?\` / `//?/`), normalizes slashes,
/// trims trailing slashes, and lowercases on Windows.
pub fn normalize_workspace_key(path: &str) -> String {
    let cleaned = clean_workspace_path(path);
    #[cfg(windows)]
    {
        cleaned.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        cleaned
    }
}

fn ws_key(workspace: &str) -> String {
    normalize_workspace_key(workspace)
}

pub(crate) fn emit_beads_changed(app: &AppHandle, workspace: &str) {
    let norm = normalize_workspace_key(workspace);
    let _ = app.emit("beads-changed", norm);
}

fn emit_convoy_update(app: &AppHandle, view: &ConvoyRunView) {
    let _ = app.emit("beads-convoy-changed", view);
}

pub fn status(app: &AppHandle, workspace: &str) -> Option<ConvoyRunView> {
    let state = app.state::<ConvoyRunnerState>();
    let key = ws_key(workspace);
    let mut view = state
        .runs
        .lock()
        .ok()
        .and_then(|m| m.get(&key).map(|r| r.view.clone()))?;
    if let Ok(waves) =
        dag_waves_for_workspace_with_app(app, Path::new(workspace), view.convoy_id.as_deref())
    {
        view.waves = waves;
    }
    Some(view)
}

pub fn pause(app: &AppHandle, workspace: &str) -> Result<ConvoyRunView, String> {
    let state = app.state::<ConvoyRunnerState>();
    let key = ws_key(workspace);
    let (view, wake) = {
        let mut map = state.runs.lock().map_err(|_| "Convoy lock poisoned")?;
        let rt = map
            .get_mut(&key)
            .ok_or_else(|| "No active convoy run for this workspace.".to_owned())?;
        rt.paused.store(true, Ordering::Relaxed);
        if rt.view.status == "running" {
            rt.view.status = "paused".into();
        }
        (rt.view.clone(), Arc::clone(&rt.wake))
    };
    notify_wake(&wake);
    emit_convoy_update(app, &view);
    Ok(view)
}

pub fn resume(app: &AppHandle, workspace: &str) -> Result<ConvoyRunView, String> {
    let state = app.state::<ConvoyRunnerState>();
    let key = ws_key(workspace);
    let (view, wake) = {
        let mut map = state.runs.lock().map_err(|_| "Convoy lock poisoned")?;
        let rt = map
            .get_mut(&key)
            .ok_or_else(|| "No active convoy run for this workspace.".to_owned())?;
        rt.paused.store(false, Ordering::Relaxed);
        if rt.view.status == "paused" {
            rt.view.status = "running".into();
        }
        (rt.view.clone(), Arc::clone(&rt.wake))
    };
    notify_wake(&wake);
    emit_convoy_update(app, &view);
    Ok(view)
}

pub fn stop(app: &AppHandle, workspace: &str) -> Result<ConvoyRunView, String> {
    let state = app.state::<ConvoyRunnerState>();
    let key = ws_key(workspace);
    let (view, wake) = {
        let mut map = state.runs.lock().map_err(|_| "Convoy lock poisoned")?;
        let rt = map
            .get_mut(&key)
            .ok_or_else(|| "No active convoy run for this workspace.".to_owned())?;
        rt.stop.store(true, Ordering::Relaxed);
        for cancel in rt.worker_cancels.values() {
            cancel.store(true, Ordering::Relaxed);
        }
        if matches!(rt.view.status.as_str(), "running" | "paused") {
            rt.view.status = "stopping".into();
        }
        (rt.view.clone(), Arc::clone(&rt.wake))
    };
    notify_wake(&wake);
    emit_convoy_update(app, &view);
    Ok(view)
}

/// Adjusts the active convoy's parallel worker cap live and wakes the scheduler immediately.
pub fn set_max_parallel(
    app: &AppHandle,
    workspace: &str,
    max_parallel: usize,
) -> Result<ConvoyRunView, String> {
    let clamped = max_parallel.clamp(1, MAX_PARALLEL_WORKERS);
    let state = app.state::<ConvoyRunnerState>();
    let key = ws_key(workspace);
    let (view, wake) = {
        let mut map = state.runs.lock().map_err(|_| "Convoy lock poisoned")?;
        let rt = map
            .get_mut(&key)
            .ok_or_else(|| "No active convoy run for this workspace.".to_owned())?;
        rt.max_parallel.store(clamped, Ordering::Relaxed);
        rt.view.max_parallel = clamped;
        (rt.view.clone(), Arc::clone(&rt.wake))
    };
    notify_wake(&wake);
    emit_convoy_update(app, &view);
    Ok(view)
}

/// Dispatches specific beads (or adopts the full ready queue when `bead_ids` is empty)
/// into the active convoy if one is already running, or starts a fresh convoy immediately.
pub fn dispatch_beads(
    app: &AppHandle,
    req: ConvoyStartRequest,
    bead_ids: Vec<String>,
) -> Result<ConvoyRunView, String> {
    let key = ws_key(&req.workspace);
    let state = app.state::<ConvoyRunnerState>();
    let requested_par = if req.max_parallel == 0 {
        DEFAULT_PARALLEL_WORKERS
    } else {
        req.max_parallel.clamp(1, MAX_PARALLEL_WORKERS)
    };
    let active_adopt = {
        let mut map = state.runs.lock().map_err(|_| "Convoy lock poisoned")?;
        if let Some(rt) = map
            .get_mut(&key)
            .filter(|rt| matches!(rt.view.status.as_str(), "running" | "paused"))
        {
            if bead_ids.is_empty() {
                rt.include_all_ready = true;
            } else {
                for id in &bead_ids {
                    rt.extra_beads.insert(id.clone());
                }
            }
            if requested_par > rt.max_parallel.load(Ordering::Relaxed) {
                rt.max_parallel.store(requested_par, Ordering::Relaxed);
                rt.view.max_parallel = requested_par;
            }
            rt.inbox_revision = rt.inbox_revision.wrapping_add(1);
            Some((
                rt.view.clone(),
                Arc::clone(&rt.wake),
                rt.view.convoy_id.clone(),
                rt.include_all_ready,
            ))
        } else {
            None
        }
    };
    if let Some((mut view, wake, scope_id, include_all)) = active_adopt {
        let wave_scope = if include_all {
            None
        } else {
            scope_id.as_deref()
        };
        if let Ok(waves) =
            dag_waves_for_workspace_with_app(app, Path::new(&req.workspace), wave_scope)
        {
            view.waves = waves.clone();
            if let Ok(mut map) = state.runs.lock() {
                if let Some(rt) = map.get_mut(&key) {
                    rt.view.waves = waves;
                }
            }
        }
        notify_wake(&wake);
        emit_convoy_update(app, &view);
        return Ok(view);
    }
    start_with_extra(app, req, bead_ids)
}

fn parse_provider(id: &str) -> Result<Provider, String> {
    match id.trim().to_ascii_lowercase().as_str() {
        "muse" => Ok(Provider::Muse),
        "codex" => Ok(Provider::Codex),
        "claude" => Ok(Provider::Claude),
        "hermes" => Ok(Provider::Hermes),
        "antigravity" | "agy" => Ok(Provider::Antigravity),
        "bonsai" => Ok(Provider::Bonsai),
        "opencode" => Ok(Provider::OpenCode),
        "subq" => Ok(Provider::SubQ),
        "mimo" => Ok(Provider::MiMo),
        "sillytavern" => Ok(Provider::SillyTavern),
        other => Err(format!("Unsupported convoy provider: {other}")),
    }
}

impl ConvoyRunView {
    fn switch_model(
        &mut self,
        run_id: &str,
        provider_id: &str,
        options: RunOptions,
    ) -> Result<(), String> {
        if self.run_id != run_id || !matches!(self.status.as_str(), "running" | "paused") {
            return Err("This convoy is no longer active. Refresh Beads.".into());
        }
        options.validate(parse_provider(provider_id)?)?;
        self.provider = provider_id.to_owned();
        self.options = options;
        Ok(())
    }
}

/// Change only future dispatches, including when the scheduler is paused.
pub fn set_worker_model(
    app: &AppHandle,
    workspace: &str,
    run_id: &str,
    provider_id: &str,
    options: RunOptions,
) -> Result<ConvoyRunView, String> {
    let provider = parse_provider(provider_id)?;
    if provider.resolve().is_none() {
        return Err(provider.missing());
    }
    let state = app.state::<ConvoyRunnerState>();
    let mut map = state.runs.lock().map_err(|_| "Convoy lock poisoned")?;
    let rt = map
        .get_mut(&ws_key(workspace))
        .ok_or("This convoy is no longer active. Refresh Beads.")?;
    rt.view.switch_model(run_id, provider_id, options)?;
    let view = rt.view.clone();
    drop(map);
    emit_convoy_update(app, &view);
    Ok(view)
}

pub fn start(app: &AppHandle, req: ConvoyStartRequest) -> Result<ConvoyRunView, String> {
    start_with_extra(app, req, Vec::new())
}

fn start_with_extra(
    app: &AppHandle,
    req: ConvoyStartRequest,
    extra_bead_ids: Vec<String>,
) -> Result<ConvoyRunView, String> {
    // MCP tool scopes are canonicalized (`\\?\C:\...`); git cannot create
    // worktrees under verbatim paths, so normalize once for the whole run.
    let ws = worktrees::strip_verbatim_prefix(PathBuf::from(req.workspace.trim()));
    if !ws.is_dir() {
        return Err("Workspace folder does not exist.".into());
    }
    let cfg = beads_policy::current_config(app);
    let raw_prov = req.provider.trim().to_ascii_lowercase();
    let triad_routing = req.triad_routing.unwrap_or_else(|| {
        cfg.triad_routing_enabled && (raw_prov.is_empty() || raw_prov == "triad")
    });
    let provider_id = if raw_prov.is_empty() || raw_prov == "triad" {
        cfg.workhorse_provider.clone()
    } else {
        raw_prov
    };
    let provider = parse_provider(&provider_id)?;
    req.options.validate(provider)?;
    if !triad_routing && provider.resolve().is_none() {
        return Err(provider.missing());
    }
    if triad_routing {
        let any_installed = [
            provider_id.as_str(),
            cfg.workhorse_provider.as_str(),
            cfg.specialist_provider.as_str(),
            cfg.orchestrator_provider.as_str(),
        ]
        .iter()
        .any(|id| parse_provider(id).ok().and_then(|p| p.resolve()).is_some());
        if !any_installed {
            return Err(provider.missing());
        }
    }
    let max_parallel = if req.max_parallel == 0 {
        DEFAULT_PARALLEL_WORKERS
    } else {
        req.max_parallel.clamp(1, MAX_PARALLEL_WORKERS)
    };
    let key = ws_key(&req.workspace);
    let state = app.state::<ConvoyRunnerState>();

    let waves = dag_waves_for_workspace_with_app(app, &ws, req.convoy_id.as_deref())?;
    let run_id = format!("convoy-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    let started_at = Utc::now().to_rfc3339();
    let view = ConvoyRunView {
        run_id: run_id.clone(),
        workspace: clean_workspace_path(&req.workspace),
        convoy_id: req.convoy_id.clone().filter(|s| !s.trim().is_empty()),
        provider: provider_id,
        options: req.options,
        triad_routing,
        max_parallel,
        isolate_worktrees: req.isolate_worktrees,
        auto_close: req.auto_close,
        status: "running".into(),
        started_at: started_at.clone(),
        finished_at: None,
        completed_count: 0,
        failed_count: 0,
        active_count: 0,
        escalated_count: 0,
        handed_off_count: 0,
        last_activity_at: started_at,
        waves,
        workers: Vec::new(),
    };

    let paused = Arc::new(AtomicBool::new(false));
    let stop = Arc::new(AtomicBool::new(false));
    let max_par_atomic = Arc::new(AtomicUsize::new(max_parallel));
    let wake = Arc::new((Mutex::new(0u64), Condvar::new()));
    let extra_beads: HashSet<String> = extra_bead_ids.into_iter().collect();
    let include_all_ready = view.convoy_id.is_none() && extra_beads.is_empty();
    {
        let mut map = state.runs.lock().map_err(|_| "Convoy lock poisoned")?;
        if map
            .get(&key)
            .is_some_and(|rt| matches!(rt.view.status.as_str(), "running" | "paused" | "stopping"))
        {
            return Err("Convoy is already active".into());
        }
        map.insert(
            key.clone(),
            RunRuntime {
                view: view.clone(),
                paused: Arc::clone(&paused),
                stop: Arc::clone(&stop),
                max_parallel: Arc::clone(&max_par_atomic),
                wake: Arc::clone(&wake),
                inbox_revision: 0,
                extra_beads,
                include_all_ready,
                worker_cancels: HashMap::new(),
                active_pids: HashMap::new(),
                temp_prompt_files: HashMap::new(),
                escalated_beads: HashMap::new(),
            },
        );
    }
    emit_convoy_update(app, &view);

    let runs = Arc::clone(&state.runs);
    let app_bg = app.clone();
    let convoy_id = view.convoy_id.clone();
    let isolate_worktrees = req.isolate_worktrees;
    let auto_close = req.auto_close;
    let initial_view = view.clone();

    spawn_convoy_thread(format!("velum-convoy-{run_id}"), move || {
        run_scheduler_loop(
            app_bg,
            runs,
            key,
            ws,
            convoy_id,
            max_par_atomic,
            isolate_worktrees,
            auto_close,
            paused,
            stop,
            wake,
        );
    });

    Ok(initial_view)
}

#[allow(clippy::too_many_arguments)]
fn run_scheduler_loop(
    app: AppHandle,
    runs: Arc<Mutex<HashMap<String, RunRuntime>>>,
    key: String,
    root_ws: PathBuf,
    convoy_id: Option<String>,
    max_parallel: Arc<AtomicUsize>,
    isolate_worktrees: bool,
    auto_close: bool,
    paused: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    wake: Arc<(Mutex<u64>, Condvar)>,
) {
    let mut active_beads: HashSet<String> = HashSet::new();
    let mut attempted_failed: HashSet<String> = HashSet::new();
    let (done_tx, done_rx) = std::sync::mpsc::channel::<WorkerDone>();
    let mut slot_seq = 0usize;
    let mut seen_wake = 0u64;
    let mut last_inbox_rev = 0u64;

    loop {
        // Drain completed worker notifications first.
        let mut any_completed = false;
        while let Ok(done) = done_rx.try_recv() {
            any_completed = true;
            active_beads.remove(&done.bead_id);
            if !done.ok && !done.escalated {
                attempted_failed.insert(done.bead_id.clone());
            }
            let include_all = runs
                .lock()
                .ok()
                .and_then(|m| m.get(&key).map(|rt| rt.include_all_ready))
                .unwrap_or(false);
            let wave_scope = if include_all {
                None
            } else {
                convoy_id.as_deref()
            };
            let waves = dag_waves_for_workspace_with_app(&app, &root_ws, wave_scope).ok();
            let updated_view = runs.lock().ok().and_then(|mut map| {
                let rt = map.get_mut(&key)?;
                rt.worker_cancels.remove(&done.agent_id);
                rt.active_pids.remove(&done.agent_id);
                rt.temp_prompt_files.remove(&done.agent_id);
                rt.view.active_count = rt
                    .view
                    .workers
                    .iter()
                    .filter(|w| w.status == "running")
                    .count();
                if let Some(waves) = waves {
                    rt.view.waves = waves;
                }
                Some(rt.view.clone())
            });
            if let Some(view) = updated_view {
                emit_convoy_update(&app, &view);
            }
        }

        if stop.load(Ordering::Relaxed) {
            if active_beads.is_empty() {
                finish_run(&app, &runs, &key, &root_ws, convoy_id.as_deref(), "stopped");
                return;
            }
            wait_wake(&wake, &mut seen_wake, Duration::from_millis(250));
            continue;
        }

        let cur_max_parallel = max_parallel
            .load(Ordering::Relaxed)
            .clamp(1, MAX_PARALLEL_WORKERS);
        let mut dispatched_any = false;
        if !paused.load(Ordering::Relaxed) && active_beads.len() < cur_max_parallel {
            let Some((revision, extra_beads, include_all_ready)) = runs.lock().ok().and_then(|m| {
                m.get(&key).map(|rt| {
                    (
                        rt.inbox_revision,
                        rt.extra_beads.clone(),
                        rt.include_all_ready,
                    )
                })
            }) else {
                return;
            };
            if revision != last_inbox_rev {
                last_inbox_rev = revision;
                for id in &extra_beads {
                    attempted_failed.remove(id);
                }
            }
            let (Ok(all_beads), Ok(ready)) = (
                beads::list_beads(&root_ws, None, None, None),
                beads::ready_beads(&root_ws, 0),
            ) else {
                if active_beads.is_empty() {
                    finish_run(
                        &app,
                        &runs,
                        &key,
                        &root_ws,
                        convoy_id.as_deref(),
                        "queue error",
                    );
                    return;
                }
                wait_wake(&wake, &mut seen_wake, Duration::from_millis(500));
                continue;
            };
            let base_scope = if include_all_ready {
                None
            } else {
                collect_convoy_scope(&all_beads, convoy_id.as_deref())
            };
            let in_scope = |id: &str| -> bool {
                if include_all_ready {
                    return true;
                }
                if extra_beads.contains(id) {
                    return true;
                }
                match base_scope.as_ref() {
                    Some(ids) => ids.contains(id),
                    None => extra_beads.is_empty(),
                }
            };

            let candidates: Vec<Bead> = ready
                .into_iter()
                .filter(|b| !is_container_kind(&b.kind))
                .filter(|b| in_scope(&b.id))
                .filter(|b| !active_beads.contains(&b.id) && !attempted_failed.contains(&b.id))
                .collect();

            if candidates.is_empty() && active_beads.is_empty() {
                let unfinished = all_beads.iter().any(|b| {
                    !is_container_kind(&b.kind) && in_scope(&b.id) && b.status != BeadStatus::Closed
                });
                let initial_status = if !attempted_failed.is_empty() {
                    "failed"
                } else if unfinished {
                    "blocked"
                } else {
                    "completed"
                };
                let should_close_convoy = convoy_id
                    .as_deref()
                    .zip(base_scope.as_ref())
                    .is_some_and(|(_, ids)| {
                        auto_close
                            && !ids.is_empty()
                            && all_beads
                                .iter()
                                .filter(|b| ids.contains(&b.id))
                                .all(|b| b.status == BeadStatus::Closed)
                    });
                // Serialize the final empty check with dashboard enqueue.
                let mut view = {
                    let Ok(mut map) = runs.lock() else {
                        return;
                    };
                    let Some(rt) = map.get_mut(&key) else {
                        return;
                    };
                    if rt.inbox_revision != revision
                        || stop.load(Ordering::Relaxed)
                        || paused.load(Ordering::Relaxed)
                    {
                        continue;
                    }
                    let now = Utc::now().to_rfc3339();
                    rt.view.status = initial_status.into();
                    rt.view.finished_at = Some(now.clone());
                    rt.view.last_activity_at = now;
                    rt.view.clone()
                };
                if should_close_convoy {
                    if let Some(cid) = convoy_id.as_deref() {
                        if beads::close_bead(
                            &root_ws,
                            cid,
                            Some("All convoy child beads completed."),
                            false,
                        )
                        .is_err()
                        {
                            if let Ok(mut map) = runs.lock() {
                                if let Some(rt) = map.get_mut(&key) {
                                    if rt.view.run_id == view.run_id {
                                        rt.view.status = "queue error".into();
                                        view = rt.view.clone();
                                    }
                                }
                            }
                        }
                    }
                }
                emit_convoy_update(&app, &view);
                return;
            }

            let mut launched_batch = false;
            for bead in candidates {
                let limit = max_parallel
                    .load(Ordering::Relaxed)
                    .clamp(1, MAX_PARALLEL_WORKERS);
                if active_beads.len() >= limit
                    || paused.load(Ordering::Relaxed)
                    || stop.load(Ordering::Relaxed)
                {
                    break;
                }
                // Snapshot the route once per dispatch. Running workers keep
                // their own provider and options even if the user switches.
                let Some((triad_on, fallback_provider_id, fallback_options, escalation_ctx)) =
                    runs.lock().ok().and_then(|map| {
                        map.get(&key).map(|rt| {
                            (
                                rt.view.triad_routing,
                                rt.view.provider.clone(),
                                rt.view.options.clone(),
                                rt.escalated_beads.get(&bead.id).cloned(),
                            )
                        })
                    })
                else {
                    break;
                };
                let is_escalated = escalation_ctx.is_some();
                let cfg = beads_policy::current_config(&app);
                let (provider_id, options, role, route_reason) = if triad_on
                    || dispatch::is_chat(&bead)
                    || dispatch::is_handoff(&bead)
                {
                    let mut resolved = beads_policy::resolve_bead_route(
                        &bead,
                        &cfg,
                        &fallback_provider_id,
                        &fallback_options,
                    );
                    if dispatch::is_chat(&bead) && !is_escalated {
                        resolved.provider = cfg.orchestrator_provider.clone();
                        resolved.options = cfg.orchestrator_options.clone();
                        resolved.role = TriadRole::Orchestrator;
                        resolved.reason = "dashboard".into();
                    }
                    if parse_provider(&resolved.provider)
                        .ok()
                        .and_then(|p| p.resolve())
                        .is_some()
                    {
                        (
                            resolved.provider,
                            resolved.options,
                            resolved.role,
                            resolved.reason,
                        )
                    } else {
                        let (id, opts) = [
                            (&fallback_provider_id, &fallback_options),
                            (&cfg.workhorse_provider, &cfg.workhorse_options),
                            (&cfg.specialist_provider, &cfg.specialist_options),
                            (&cfg.orchestrator_provider, &cfg.orchestrator_options),
                        ]
                        .into_iter()
                        .find(|(id, _)| parse_provider(id).ok().and_then(|p| p.resolve()).is_some())
                        .unwrap_or((&fallback_provider_id, &fallback_options));
                        (
                            id.clone(),
                            opts.clone(),
                            resolved.role,
                            format!("fallback({})", resolved.provider),
                        )
                    }
                } else {
                    (
                        fallback_provider_id.clone(),
                        fallback_options,
                        beads_policy::role_for_agent(&fallback_provider_id, &cfg),
                        "single-provider".into(),
                    )
                };
                let Ok(provider) = parse_provider(&provider_id) else {
                    attempted_failed.insert(bead.id.clone());
                    continue;
                };
                slot_seq += 1;
                let agent_id = format!("{provider_id}-w{slot_seq}");
                if let Err(e) = beads::claim_bead(&root_ws, &bead.id, &agent_id) {
                    attempted_failed.insert(bead.id.clone());
                    let _ = beads::add_note(&root_ws, &bead.id, &format!("Dispatch failed: {e}"));
                    continue;
                }

                let need_worktree = isolate_worktrees
                    && !dispatch::is_chat(&bead)
                    && !dispatch::is_peer(&bead)
                    && !dispatch::is_readonly_broadcast(&bead);

                let _ = beads::pin_hook(
                    &root_ws,
                    &agent_id,
                    &bead.id,
                    Some(role.gas_town_role()),
                    None,
                    None,
                    Some(&format!(
                        "Dispatched by Triad Convoy Runner ({}, {route_reason})",
                        role.label()
                    )),
                );

                let cancel = Arc::new(AtomicBool::new(false));
                active_beads.insert(bead.id.clone());
                dispatched_any = true;
                launched_batch = true;

                let worker_role_label = if is_escalated {
                    "escalated".to_owned()
                } else {
                    role.as_str().to_owned()
                };
                let handoff_kind = if is_escalated {
                    Some("escalation".to_owned())
                } else if dispatch::is_peer(&bead) {
                    if dispatch::peer_depth(&bead) <= 1 {
                        Some("peer_ask".to_owned())
                    } else {
                        Some("peer_reply".to_owned())
                    }
                } else if dispatch::is_handoff(&bead) {
                    if bead.title.starts_with("Reply ·")
                        || bead.labels.iter().any(|l| l == "convoy-direct")
                    {
                        Some("direct_reply".to_owned())
                    } else {
                        Some("delegation".to_owned())
                    }
                } else {
                    None
                };
                let handed_off_from = if let Some(ref esc) = escalation_ctx {
                    Some(esc.from_agent.clone())
                } else if dispatch::is_peer(&bead) {
                    dispatch::peer_from(&bead).map(str::to_owned)
                } else if let Some(last_ho) = bead.handoffs.last() {
                    Some(last_ho.from.clone())
                } else if dispatch::is_handoff(&bead)
                    && !bead.labels.iter().any(|l| l == "convoy-direct")
                {
                    Some(cfg.orchestrator_provider.clone())
                } else {
                    None
                };
                let now = Utc::now().to_rfc3339();
                let worker_view = ConvoyWorkerView {
                    bead_id: bead.id.clone(),
                    title: bead.title.clone(),
                    agent_id: agent_id.clone(),
                    provider: provider_id.clone(),
                    role: worker_role_label,
                    branch: None,
                    worktree_path: None,
                    status: "running".into(),
                    started_at: now.clone(),
                    finished_at: None,
                    last_line: if need_worktree {
                        format!(
                            "Preparing worktree & starting {} ({}) worker…",
                            provider.label(),
                            role.label()
                        )
                    } else {
                        format!("Starting {} ({}) worker…", provider.label(), role.label())
                    },
                    summary: None,
                    error: None,
                    phase: "preparing".into(),
                    last_activity_at: now.clone(),
                    is_silent: false,
                    active_tool: None,
                    active_tool_detail: None,
                    route_reason: route_reason.clone(),
                    parent_bead_id: bead.parent_id.clone(),
                    handoff_kind,
                    handed_off_from,
                    handed_off_to: None,
                };
                if let Ok(mut map) = runs.lock() {
                    if let Some(rt) = map.get_mut(&key) {
                        if stop.load(Ordering::Relaxed) {
                            cancel.store(true, Ordering::Relaxed);
                        }
                        rt.worker_cancels
                            .insert(agent_id.clone(), Arc::clone(&cancel));
                        rt.view.workers.push(worker_view);
                        rt.view.active_count = rt
                            .view
                            .workers
                            .iter()
                            .filter(|w| w.status == "running")
                            .count();
                        rt.view.last_activity_at = now;
                    }
                }

                let app_w = app.clone();
                let runs_w = Arc::clone(&runs);
                let key_w = key.clone();
                let root_w = root_ws.clone();
                let done_tx_w = done_tx.clone();
                let wake_w = Arc::clone(&wake);
                let orch_id = cfg.orchestrator_provider.clone();
                let thread_name = format!("velum-worker-{agent_id}");
                spawn_convoy_thread(thread_name, move || {
                    run_convoy_worker(
                        app_w,
                        runs_w,
                        key_w,
                        root_w,
                        need_worktree,
                        bead,
                        agent_id,
                        provider,
                        provider_id,
                        role,
                        escalation_ctx,
                        orch_id,
                        options,
                        auto_close,
                        cancel,
                        done_tx_w,
                        wake_w,
                    );
                });
            }

            if launched_batch {
                let wave_scope = if include_all_ready {
                    None
                } else {
                    convoy_id.as_deref()
                };
                let waves = dag_waves_for_workspace_with_app(&app, &root_ws, wave_scope).ok();
                let updated_view = runs.lock().ok().and_then(|mut map| {
                    let rt = map.get_mut(&key)?;
                    if let Some(waves) = waves {
                        rt.view.waves = waves;
                    }
                    Some(rt.view.clone())
                });
                if let Some(view) = updated_view {
                    emit_convoy_update(&app, &view);
                }
            }
        }

        if any_completed || dispatched_any {
            continue;
        }
        wait_wake(&wake, &mut seen_wake, Duration::from_millis(1500));
    }
}

fn bead_branch(bead_id: &str) -> String {
    format!("velum/bead-{bead_id}")
}

struct ProvisionedWorktree {
    path: PathBuf,
    branch: String,
    /// Predecessor bead branches whose commits are already in this worktree.
    stacked_on: Vec<String>,
    /// Predecessor branches that could not be merged automatically.
    conflicts: Vec<String>,
}

impl ProvisionedWorktree {
    fn prompt_note(&self) -> Option<String> {
        if self.stacked_on.is_empty() && self.conflicts.is_empty() {
            return None;
        }
        let mut note = String::new();
        if !self.stacked_on.is_empty() {
            note.push_str(&format!(
                "\n\nYour isolated worktree already contains the committed work of predecessor branches: {}. Build on it directly; do not re-implement it.",
                self.stacked_on.join(", ")
            ));
        }
        if !self.conflicts.is_empty() {
            note.push_str(&format!(
                "\nThese predecessor branches conflicted and were NOT merged: {}. Inspect them with git and integrate only what your task needs.",
                self.conflicts.join(", ")
            ));
        }
        Some(note)
    }
}

/// Branches of `Blocks` predecessors that carry committed work not yet in `HEAD`.
fn predecessor_branches(root_ws: &Path, bead: &Bead) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for dep in bead.deps.iter().filter(|d| d.kind == DepKind::Blocks) {
        let branch = bead_branch(&dep.target_id);
        if out.contains(&branch) || !worktrees::branch_exists(root_ws, &branch) {
            continue;
        }
        if worktrees::commits_ahead(root_ws, "HEAD", &branch).unwrap_or(0) > 0 {
            out.push(branch);
        }
    }
    out
}

/// Creates (or reuses) the isolated worktree for `bead`, stacked on the
/// committed branches of its predecessors so dependent beads see prior work.
fn provision_worker_worktree(root_ws: &Path, bead: &Bead) -> Result<ProvisionedWorktree, String> {
    let branch = bead_branch(&bead.id);
    let wt_path = worktrees::suggest_worktree_path(root_ws, &bead.id);
    let preds = predecessor_branches(root_ws, bead);
    if !wt_path.join(".git").is_file() {
        let _ = worktrees::prune_worktrees(root_ws);
        let base = preds.first().map(String::as_str);
        let created = if worktrees::branch_exists(root_ws, &branch) {
            // Recycle empty branches left behind by earlier failed attempts so
            // they start from the current base instead of a stale commit.
            let base_ref = base.unwrap_or("HEAD");
            if worktrees::commits_ahead(root_ws, base_ref, &branch) == Some(0) {
                let _ = worktrees::reset_branch(root_ws, &branch, base_ref);
            }
            worktrees::add_worktree(root_ws, &wt_path, &branch, None, false)
        } else {
            worktrees::add_worktree(root_ws, &wt_path, &branch, base, true)
        };
        created.map_err(|e| {
            format!(
                "Could not isolate {}: {e}. Check Git or toggle Worktrees OFF.",
                bead.id
            )
        })?;
    }
    let mut stacked_on = Vec::new();
    let mut conflicts = Vec::new();
    for pred in preds {
        if worktrees::commits_ahead(&wt_path, "HEAD", &pred).unwrap_or(0) == 0 {
            stacked_on.push(pred);
            continue;
        }
        match worktrees::merge_branch(&wt_path, &pred) {
            Ok(()) => stacked_on.push(pred),
            Err(_) => conflicts.push(pred),
        }
    }
    Ok(ProvisionedWorktree {
        path: wt_path,
        branch,
        stacked_on,
        conflicts,
    })
}

fn finish_run(
    app: &AppHandle,
    runs: &Arc<Mutex<HashMap<String, RunRuntime>>>,
    key: &str,
    root_ws: &Path,
    convoy_id: Option<&str>,
    status: &str,
) {
    let waves = dag_waves_for_workspace_with_app(app, root_ws, convoy_id).ok();
    let updated_view = runs.lock().ok().and_then(|mut map| {
        let rt = map.get_mut(key)?;
        let now = Utc::now().to_rfc3339();
        rt.view.status = status.to_owned();
        rt.view.active_count = 0;
        rt.view.finished_at = Some(now.clone());
        rt.view.last_activity_at = now;
        if let Some(waves) = waves {
            rt.view.waves = waves;
        }
        Some(rt.view.clone())
    });
    if let Some(view) = updated_view {
        emit_convoy_update(app, &view);
    }
}

#[allow(clippy::too_many_arguments)]
fn run_convoy_worker(
    app: AppHandle,
    runs: Arc<Mutex<HashMap<String, RunRuntime>>>,
    key: String,
    root_ws: PathBuf,
    need_worktree: bool,
    bead: Bead,
    agent_id: String,
    provider: Provider,
    provider_id: String,
    role: TriadRole,
    escalation_ctx: Option<EscalationContext>,
    orchestrator_id: String,
    options: RunOptions,
    auto_close: bool,
    cancel: Arc<AtomicBool>,
    done_tx: std::sync::mpsc::Sender<WorkerDone>,
    wake: Arc<(Mutex<u64>, Condvar)>,
) {
    let is_escalated = escalation_ctx.is_some();
    let is_chat = dispatch::is_chat(&bead);
    let is_peer = dispatch::is_peer(&bead);
    let mut stack_note: Option<String> = None;
    let exec_ws = if need_worktree {
        match provision_worker_worktree(&root_ws, &bead) {
            Ok(provisioned) => {
                stack_note = provisioned.prompt_note();
                let wt_path = provisioned.path;
                let branch = provisioned.branch;
                let wt_str = wt_path.to_string_lossy().into_owned();
                let _ = beads::pin_hook(
                    &root_ws,
                    &agent_id,
                    &bead.id,
                    Some(role.gas_town_role()),
                    Some(&branch),
                    Some(&wt_str),
                    Some(&format!(
                        "Worktree provisioned for {} ({})",
                        provider.label(),
                        role.label()
                    )),
                );
                let updated_view = runs.lock().ok().and_then(|mut map| {
                    let rt = map.get_mut(&key)?;
                    if let Some(w) = rt
                        .view
                        .workers
                        .iter_mut()
                        .rev()
                        .find(|w| w.agent_id == agent_id)
                    {
                        w.branch = Some(branch);
                        w.worktree_path = Some(wt_str);
                        w.last_line =
                            format!("Starting {} ({}) worker…", provider.label(), role.label());
                    }
                    Some(rt.view.clone())
                });
                if let Some(view) = updated_view {
                    emit_convoy_update(&app, &view);
                }
                wt_path
            }
            Err(err) => {
                let (ok, escalated) = complete_worker(
                    &app,
                    &runs,
                    &key,
                    &root_ws,
                    &bead.id,
                    &agent_id,
                    &provider_id,
                    is_chat,
                    false,
                    None,
                    Some(err),
                    false,
                    false,
                    None,
                );
                let _ = done_tx.send(WorkerDone {
                    bead_id: bead.id,
                    agent_id,
                    ok,
                    escalated,
                });
                notify_wake(&wake);
                return;
            }
        }
    } else {
        root_ws.clone()
    };
    let role_banner = match (role, is_escalated) {
        (TriadRole::Specialist, true) => {
            "ESCALATED SPECIALIST (Hard Choices / Asset Creation — previous workhorse attempt failed; resolve root cause decisively)"
        }
        (TriadRole::Specialist, false) => "SPECIALIST (Assets, Design & Hard Architectural Choices)",
        (TriadRole::Orchestrator, _) => "ORCHESTRATOR (Planning & Verification)",
        (TriadRole::Workhorse, _) => "WORKHORSE (Implementation & Verification)",
    };
    let mut prompt_text = format!(
        "You are autonomous worker `{agent_id}` ({role_banner}) executing Velum Bead `{}`: {}\n\
Orchestrator: `{orchestrator_id}`\n\n\
Description:\n{}\n\n\
Working directory: {}\n\
Complete this bead cleanly, verify with tests/checks where appropriate, and provide a concise 2-sentence completion summary.",
        bead.id,
        bead.title,
        if bead.description.trim().is_empty() {
            "(no additional description)"
        } else {
            bead.description.trim()
        },
        exec_ws.display()
    );

    if let Some(ref esc) = escalation_ctx {
        prompt_text.push_str(&format!(
            "\n\n<escalation-context>\nPrevious attempt by `{}` ({}) failed.",
            esc.from_agent, esc.from_provider
        ));
        if let Some(ref err) = esc.prior_error {
            let trimmed: String = err.trim().chars().take(600).collect();
            if !trimmed.is_empty() {
                prompt_text.push_str(&format!("\nPrior error: {trimmed}"));
            }
        }
        if !bead.notes.is_empty() {
            prompt_text.push_str("\nRecent bead notes:");
            let start = bead.notes.len().saturating_sub(6);
            for note in &bead.notes[start..] {
                let snippet: String = note.chars().take(320).collect();
                prompt_text.push_str(&format!("\n- {snippet}"));
            }
        }
        prompt_text.push_str("\n</escalation-context>");
    }

    dispatch::prepare(&root_ws, &bead, &mut prompt_text);
    if let Some(note) = stack_note.as_deref() {
        prompt_text.push_str(note);
    }
    if need_worktree {
        prompt_text.push_str(
            "\nYou are working in an isolated git worktree. Leave your finished changes in it; the convoy commits them to your bead branch automatically so dependent tasks build on your work.",
        );
    }
    if is_chat {
        if let Ok(map) = runs.lock() {
            if let Some(rt) = map.get(&key) {
                prompt_text.push_str("\n\nWorker status at dispatch (context only):");
                for worker in rt
                    .view
                    .workers
                    .iter()
                    .rev()
                    .filter(|w| w.bead_id != bead.id)
                    .take(12)
                {
                    prompt_text.push_str(&format!(
                        "\n{} {} {} {}",
                        worker.agent_id,
                        worker.bead_id,
                        worker.status,
                        worker.last_line.chars().take(200).collect::<String>()
                    ));
                }
            }
        }
    }
    let Some(exe) = provider.resolve() else {
        let err = provider.missing();
        let (ok, escalated) = complete_worker(
            &app,
            &runs,
            &key,
            &root_ws,
            &bead.id,
            &agent_id,
            &provider_id,
            is_chat,
            false,
            None,
            Some(err),
            false,
            true,
            None,
        );
        let _ = done_tx.send(WorkerDone {
            bead_id: bead.id,
            agent_id,
            ok,
            escalated,
        });
        notify_wake(&wake);
        return;
    };

    let prompt_file = std::env::temp_dir().join(format!(
        "velum-convoy-{}-{}.txt",
        bead.id,
        uuid::Uuid::new_v4().simple()
    ));
    if let Err(e) = std::fs::write(&prompt_file, provider.input(&prompt_text)) {
        let (ok, escalated) = complete_worker(
            &app,
            &runs,
            &key,
            &root_ws,
            &bead.id,
            &agent_id,
            &provider_id,
            is_chat,
            false,
            None,
            Some(format!("Failed writing worker prompt: {e}")),
            false,
            true,
            None,
        );
        let _ = done_tx.send(WorkerDone {
            bead_id: bead.id,
            agent_id,
            ok,
            escalated,
        });
        notify_wake(&wake);
        return;
    }

    let stopped_before_spawn = runs.lock().ok().is_some_and(|mut map| {
        if let Some(rt) = map.get_mut(&key) {
            if rt.stop.load(Ordering::Relaxed) || cancel.load(Ordering::Relaxed) {
                true
            } else {
                rt.temp_prompt_files
                    .insert(agent_id.clone(), prompt_file.clone());
                false
            }
        } else {
            cancel.load(Ordering::Relaxed)
        }
    });
    if stopped_before_spawn {
        let _ = std::fs::remove_file(&prompt_file);
        let (ok, escalated) = complete_worker(
            &app,
            &runs,
            &key,
            &root_ws,
            &bead.id,
            &agent_id,
            &provider_id,
            is_chat,
            false,
            None,
            Some("Stopped by user.".into()),
            false,
            false,
            None,
        );
        let _ = done_tx.send(WorkerDone {
            bead_id: bead.id,
            agent_id,
            ok,
            escalated,
        });
        notify_wake(&wake);
        return;
    }

    let mut cmd = match crate::providers::exec_command(
        provider,
        &exe,
        "",
        &exec_ws,
        &prompt_file,
        true,
        &options,
    ) {
        Ok(c) => c,
        Err(e) => {
            if let Ok(mut map) = runs.lock() {
                if let Some(rt) = map.get_mut(&key) {
                    rt.temp_prompt_files.remove(&agent_id);
                }
            }
            let _ = std::fs::remove_file(&prompt_file);
            let (ok, escalated) = complete_worker(
                &app,
                &runs,
                &key,
                &root_ws,
                &bead.id,
                &agent_id,
                &provider_id,
                is_chat,
                false,
                None,
                Some(e),
                false,
                true,
                None,
            );
            let _ = done_tx.send(WorkerDone {
                bead_id: bead.id,
                agent_id,
                ok,
                escalated,
            });
            notify_wake(&wake);
            return;
        }
    };
    cmd.env("VELUM_SWARM_DEPTH", "1");
    cmd.env("VELUM_BEADS_ROOT", &root_ws);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            if let Ok(mut map) = runs.lock() {
                if let Some(rt) = map.get_mut(&key) {
                    rt.temp_prompt_files.remove(&agent_id);
                }
            }
            let _ = std::fs::remove_file(&prompt_file);
            let (ok, escalated) = complete_worker(
                &app,
                &runs,
                &key,
                &root_ws,
                &bead.id,
                &agent_id,
                &provider_id,
                is_chat,
                false,
                None,
                Some(format!("Failed spawning worker: {e}")),
                false,
                true,
                None,
            );
            let _ = done_tx.send(WorkerDone {
                bead_id: bead.id,
                agent_id,
                ok,
                escalated,
            });
            notify_wake(&wake);
            return;
        }
    };

    let child_pid = child.id();
    let stopped_during_spawn = runs.lock().ok().is_some_and(|mut map| {
        if let Some(rt) = map.get_mut(&key) {
            if rt.stop.load(Ordering::Relaxed) || cancel.load(Ordering::Relaxed) {
                rt.temp_prompt_files.remove(&agent_id);
                true
            } else {
                rt.active_pids.insert(agent_id.clone(), child_pid);
                false
            }
        } else {
            cancel.load(Ordering::Relaxed)
        }
    });

    let result = if stopped_during_spawn {
        terminate_worker_pid(child_pid);
        let _ = child.kill();
        Err("Stopped by user.".into())
    } else {
        supervise(
            &mut child,
            provider,
            &agent_id,
            &exec_ws,
            &prompt_text,
            options,
            &cancel,
            |update, last| update_worker_activity(&app, &runs, &key, &agent_id, update, last),
        )
    };
    if matches!(child.try_wait(), Ok(None)) {
        terminate_worker_pid(child.id());
        let _ = child.kill();
    }
    let _ = child.wait();
    let _ = std::fs::remove_file(&prompt_file);
    if let Ok(mut map) = runs.lock() {
        if let Some(rt) = map.get_mut(&key) {
            rt.active_pids.remove(&agent_id);
            rt.temp_prompt_files.remove(&agent_id);
        }
    }
    let result = if cancel.load(Ordering::Relaxed) {
        Err("Stopped by user.".into())
    } else {
        result
    };
    let result = result.and_then(|text| {
        if is_chat || is_peer {
            let mut now_emit = Instant::now() - Duration::from_secs(1);
            update_worker_activity(
                &app,
                &runs,
                &key,
                &agent_id,
                WorkerActivityUpdate {
                    phase: Some("staging_handoff"),
                    last_line: Some("Staging handoffs…"),
                    is_silent: Some(false),
                    active_tool: Some(None),
                    active_tool_detail: Some(None),
                    immediate: true,
                },
                &mut now_emit,
            );
        }
        dispatch::accept(
            &root_ws,
            &bead,
            text,
            &beads_policy::current_config(&app),
            &agent_id,
            &provider_id,
        )
    });
    let (ok, summary_text, err_msg, outcome) = match result {
        Ok(out) => (true, Some(out.summary.clone()), None, Some(out)),
        Err(error) => (false, None, Some(error), None),
    };

    // Commit isolated work BEFORE closing the bead: closing unblocks dependents,
    // whose worktrees are stacked on this branch.
    if ok && need_worktree && !is_chat && !is_peer {
        let title: String = bead.title.chars().take(72).collect();
        let message = format!("convoy({}): {title}", bead.id);
        let note = match worktrees::commit_all(&exec_ws, &message) {
            Ok(Some(sha)) => format!(
                "Convoy committed worktree changes to {} at {sha}.",
                bead_branch(&bead.id)
            ),
            Ok(None) => format!(
                "Convoy found no uncommitted changes in {}.",
                bead_branch(&bead.id)
            ),
            Err(e) => format!("Convoy could not auto-commit worktree changes: {e}"),
        };
        let _ = beads::add_note(&root_ws, &bead.id, &note);
    }

    let (ok, escalated) = complete_worker(
        &app,
        &runs,
        &key,
        &root_ws,
        &bead.id,
        &agent_id,
        &provider_id,
        is_chat,
        ok,
        summary_text,
        err_msg,
        auto_close || is_chat || is_peer,
        true,
        outcome.as_ref(),
    );
    let _ = done_tx.send(WorkerDone {
        bead_id: bead.id,
        agent_id,
        ok,
        escalated,
    });
    notify_wake(&wake);
}

#[allow(clippy::too_many_arguments)]
fn supervise(
    child: &mut std::process::Child,
    provider: Provider,
    agent: &str,
    ws: &Path,
    prompt: &str,
    options: RunOptions,
    cancel: &AtomicBool,
    mut report: impl FnMut(WorkerActivityUpdate<'_>, &mut Instant),
) -> Result<String, String> {
    use crate::provider_control::Client;
    let (tx, rx) = std::sync::mpsc::sync_channel(256);
    fn drain(
        name: &'static str,
        pipe: impl std::io::Read + Send + 'static,
        stderr: bool,
        tx: std::sync::mpsc::SyncSender<(bool, String)>,
    ) {
        spawn_convoy_thread(name, move || {
            for line in BufReader::new(pipe).split(b'\n').map_while(Result::ok) {
                if tx
                    .send((stderr, String::from_utf8_lossy(&line).into_owned()))
                    .is_err()
                {
                    break;
                }
            }
        });
    }
    drain(
        "velum-worker-stdout",
        child.stdout.take().ok_or("Missing worker stdout")?,
        false,
        tx.clone(),
    );
    drain(
        "velum-worker-stderr",
        child.stderr.take().ok_or("Missing worker stderr")?,
        true,
        tx,
    );
    let mut control = if let Some(input) = child.stdin.take() {
        let (broker, commands) = crate::interactions::Broker::new(agent.to_owned());
        let path = ws.display().to_string();
        Some(match provider {
            Provider::Muse => Client::Muse(Box::new(crate::muse_msp::Client::new(
                input,
                broker,
                commands,
                String::new(),
                path,
                prompt.into(),
                prompt.into(),
                options,
                true,
            )?)),
            Provider::Codex => Client::Codex(Box::new(crate::codex_control::Client::new(
                input,
                broker,
                commands,
                String::new(),
                path,
                prompt.into(),
                options,
                true,
                None,
            )?)),
            Provider::Claude => Client::Claude(Box::new(crate::claude_control::Client::new(
                input,
                broker,
                commands,
                prompt,
                &[],
            )?)),
            _ => return Err("Unexpected provider control pipe".into()),
        })
    } else {
        None
    };
    let mut stream = Stream::new(provider);
    let mut answer = String::new();
    let mut diagnostic = String::new();
    let mut last_emit = Instant::now() - Duration::from_secs(1);
    let mut activity = Instant::now();
    let mut warned = false;
    let mut ended = false;
    let mut exited = None;
    let mut current_phase: &'static str = "preparing";
    let mut current_tool: Option<String> = None;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Stopped by user.".into());
        }
        let silence = crate::runner::silence_state(activity.elapsed().as_millis() as u64);
        if silence == crate::runner::Silence::Expired {
            return Err(format!("No worker output for 10 minutes. {diagnostic}"));
        }
        if !warned && silence == crate::runner::Silence::Warn {
            current_phase = "silent_warn";
            report(
                WorkerActivityUpdate {
                    phase: Some("silent_warn"),
                    last_line: Some("Waiting for provider • silent for 2 minutes"),
                    is_silent: Some(true),
                    active_tool: None,
                    active_tool_detail: None,
                    immediate: true,
                },
                &mut last_emit,
            );
            warned = true;
        }
        if let Some(client) = control.as_mut() {
            client.poll()?;
            if client.broker().waiting() {
                return Err("Worker requested interactive input. Review the task in Agent Dock before retrying.".into());
            }
        }
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            if exited.get_or_insert_with(Instant::now).elapsed() > Duration::from_secs(2) {
                return Err(format!(
                    "Worker exited ({status}) without closing output. {diagnostic}"
                ));
            }
        }
        let (stderr, line) = match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(item) => item,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                    if status.success() && control.is_none() && (ended || !answer.trim().is_empty())
                    {
                        return Ok(answer);
                    }
                    return Err(format!(
                        "Worker exited ({status}) without a successful turn. {diagnostic}"
                    ));
                }
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
        };
        if stderr {
            diagnostic = line.chars().take(400).collect();
            continue;
        }
        activity = Instant::now();
        let recovered_from_silence = warned;
        warned = false;
        let events = match control.as_mut() {
            Some(client) => client.observe_line(&line)?,
            None => stream.fold_line(&line),
        };
        let mut emitted_recovery = false;
        for ev in events {
            match ev {
                AgentEvent::AssistantDelta { text } => {
                    if answer.len() < 65536 {
                        answer.push_str(&text);
                    }
                    let phase_changed = current_phase != "streaming";
                    let cleared_tool = current_tool.take().is_some();
                    current_phase = "streaming";
                    let snippet = text.lines().last().map(str::trim).filter(|s| !s.is_empty());
                    if phase_changed || cleared_tool || recovered_from_silence || snippet.is_some()
                    {
                        report(
                            WorkerActivityUpdate {
                                phase: Some("streaming"),
                                last_line: snippet,
                                is_silent: Some(false),
                                active_tool: cleared_tool.then_some(None),
                                active_tool_detail: cleared_tool.then_some(None),
                                immediate: phase_changed || cleared_tool || recovered_from_silence,
                            },
                            &mut last_emit,
                        );
                        emitted_recovery = true;
                    }
                }
                AgentEvent::Reasoning { text, .. } => {
                    let phase_changed = current_phase != "thinking";
                    let cleared_tool = current_tool.take().is_some();
                    current_phase = "thinking";
                    let snippet = text
                        .lines()
                        .last()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("Thinking…");
                    report(
                        WorkerActivityUpdate {
                            phase: Some("thinking"),
                            last_line: Some(snippet),
                            is_silent: Some(false),
                            active_tool: cleared_tool.then_some(None),
                            active_tool_detail: cleared_tool.then_some(None),
                            immediate: phase_changed || cleared_tool || recovered_from_silence,
                        },
                        &mut last_emit,
                    );
                    emitted_recovery = true;
                }
                AgentEvent::ToolStart { name, detail, .. } => {
                    current_phase = "tool_running";
                    current_tool = Some(name.clone());
                    let detail_clean = detail.as_deref().map(str::trim).filter(|s| !s.is_empty());
                    let summary_line = match detail_clean {
                        Some(d) => format!("Using {name}: {d}"),
                        None => format!("Using {name}"),
                    };
                    report(
                        WorkerActivityUpdate {
                            phase: Some("tool_running"),
                            last_line: Some(&summary_line),
                            is_silent: Some(false),
                            active_tool: Some(Some(&name)),
                            active_tool_detail: Some(detail_clean),
                            immediate: true,
                        },
                        &mut last_emit,
                    );
                    emitted_recovery = true;
                }
                AgentEvent::ToolEnd { status, .. } => {
                    current_phase = "thinking";
                    current_tool = None;
                    let summary_line = format!("Tool finished ({status})");
                    report(
                        WorkerActivityUpdate {
                            phase: Some("thinking"),
                            last_line: Some(&summary_line),
                            is_silent: Some(false),
                            active_tool: Some(None),
                            active_tool_detail: Some(None),
                            immediate: true,
                        },
                        &mut last_emit,
                    );
                    emitted_recovery = true;
                }
                AgentEvent::ProviderProgress { progress } => {
                    let msg = progress.message();
                    let next_phase = match progress.phase {
                        crate::provider_progress::Phase::Connecting
                        | crate::provider_progress::Phase::Retrying => "preparing",
                        crate::provider_progress::Phase::Connected => "thinking",
                    };
                    let phase_changed = current_phase != next_phase;
                    current_phase = next_phase;
                    report(
                        WorkerActivityUpdate {
                            phase: Some(next_phase),
                            last_line: Some(&msg),
                            is_silent: Some(false),
                            active_tool: None,
                            active_tool_detail: None,
                            immediate: phase_changed || recovered_from_silence,
                        },
                        &mut last_emit,
                    );
                    emitted_recovery = true;
                }
                AgentEvent::Activity { text } => {
                    let next_phase = if current_phase == "tool_running" {
                        "tool_running"
                    } else {
                        "thinking"
                    };
                    let phase_changed = current_phase != next_phase;
                    current_phase = next_phase;
                    report(
                        WorkerActivityUpdate {
                            phase: Some(next_phase),
                            last_line: Some(&text),
                            is_silent: Some(false),
                            active_tool: None,
                            active_tool_detail: None,
                            immediate: phase_changed || recovered_from_silence,
                        },
                        &mut last_emit,
                    );
                    emitted_recovery = true;
                }
                AgentEvent::TurnEnd {
                    status,
                    text,
                    reason,
                } => {
                    if status != "completed" || control.as_ref().is_some_and(Client::denied) {
                        return Err(
                            reason.unwrap_or_else(|| format!("Turn ended: {status}. {diagnostic}"))
                        );
                    }
                    if let Some(text) = text.filter(|s| !s.trim().is_empty()) {
                        answer = text;
                    }
                    // Protocol hosts remain alive for the next turn.
                    if control.is_some() {
                        return Ok(answer);
                    }
                    ended = true;
                }
                _ => {}
            }
        }
        if recovered_from_silence && !emitted_recovery {
            let next_phase = if current_tool.is_some() {
                "tool_running"
            } else {
                "thinking"
            };
            current_phase = next_phase;
            report(
                WorkerActivityUpdate {
                    phase: Some(next_phase),
                    last_line: None,
                    is_silent: Some(false),
                    active_tool: None,
                    active_tool_detail: None,
                    immediate: true,
                },
                &mut last_emit,
            );
        }
    }
}

fn update_worker_activity(
    app: &AppHandle,
    runs: &Arc<Mutex<HashMap<String, RunRuntime>>>,
    key: &str,
    agent_id: &str,
    update: WorkerActivityUpdate<'_>,
    last_emit: &mut Instant,
) {
    if !update.immediate && last_emit.elapsed() < Duration::from_millis(250) {
        return;
    }
    *last_emit = Instant::now();
    let updated_view = runs.lock().ok().and_then(|mut map| {
        let rt = map.get_mut(key)?;
        let now = Utc::now().to_rfc3339();
        if let Some(w) = rt
            .view
            .workers
            .iter_mut()
            .rev()
            .find(|w| w.agent_id == agent_id)
        {
            if let Some(phase) = update.phase {
                w.phase = phase.to_owned();
            }
            if let Some(snippet) = update.last_line {
                w.last_line = snippet.chars().take(120).collect();
            }
            if let Some(is_silent) = update.is_silent {
                w.is_silent = is_silent;
            }
            if let Some(tool_opt) = update.active_tool {
                w.active_tool = tool_opt.map(str::to_owned);
            }
            if let Some(detail_opt) = update.active_tool_detail {
                w.active_tool_detail = detail_opt.map(|d| d.chars().take(120).collect());
            }
            w.last_activity_at = now.clone();
        }
        rt.view.last_activity_at = now;
        Some(rt.view.clone())
    });
    if let Some(view) = updated_view {
        emit_convoy_update(app, &view);
    }
}

#[allow(clippy::too_many_arguments)]
fn complete_worker(
    app: &AppHandle,
    runs: &Arc<Mutex<HashMap<String, RunRuntime>>>,
    key: &str,
    root_ws: &Path,
    bead_id: &str,
    agent_id: &str,
    provider_used: &str,
    is_chat: bool,
    ok: bool,
    summary: Option<String>,
    mut error: Option<String>,
    auto_close: bool,
    allow_escalate: bool,
    handoff_outcome: Option<&dispatch::AcceptOutcome>,
) -> (bool, bool) {
    let mut ok = ok;
    let ws_str = root_ws.to_string_lossy().into_owned();
    let mut escalated = false;
    let mut escalation_target: Option<String> = None;

    if ok {
        if let Some(s) = summary.as_deref() {
            let _ = beads::add_note(root_ws, bead_id, s);
        }
        if auto_close {
            if let Err(e) = beads::close_bead(
                root_ws,
                bead_id,
                summary
                    .as_deref()
                    .or(Some("Completed by Autonomous Convoy Runner.")),
                false,
            ) {
                ok = false;
                error = Some(format!("Could not close {bead_id}: {e}"));
            }
        } else {
            // Release worker hook & roster working status while keeping bead InProgress for review.
            let _ = beads::clear_hook(root_ws, agent_id);
        }
    }

    if !ok {
        if let Some(e) = error.as_deref() {
            let _ = beads::add_note(root_ws, bead_id, &format!("Convoy worker error: {e}"));
        }
        let cfg = beads_policy::current_config(app);
        let can_escalate = allow_escalate
            && cfg.auto_escalate_to_specialist
            && provider_used != cfg.specialist_provider
            && parse_provider(&cfg.specialist_provider)
                .ok()
                .and_then(|p| p.resolve())
                .is_some()
            && runs.lock().ok().is_some_and(|mut map| {
                map.get_mut(key).is_some_and(|rt| {
                    if !rt.stop.load(Ordering::Relaxed)
                        && rt.view.triad_routing
                        && !rt.escalated_beads.contains_key(bead_id)
                    {
                        rt.escalated_beads.insert(
                            bead_id.to_owned(),
                            EscalationContext {
                                from_agent: agent_id.to_owned(),
                                from_provider: provider_used.to_owned(),
                                prior_error: error.clone(),
                            },
                        );
                        true
                    } else {
                        false
                    }
                })
            });

        if can_escalate {
            escalated = true;
            escalation_target = Some(cfg.specialist_provider.clone());
            let esc_note = match error.as_deref() {
                Some(e) if !e.trim().is_empty() => format!(
                    "Auto-escalated from `{agent_id}` ({provider_used}) to specialist `{}` after error: {}",
                    cfg.specialist_provider,
                    e.trim().chars().take(400).collect::<String>()
                ),
                _ => format!(
                    "Auto-escalated from `{agent_id}` ({provider_used}) to specialist `{}`.",
                    cfg.specialist_provider
                ),
            };
            let _ = beads::handoff_bead(
                root_ws,
                bead_id,
                Some(agent_id),
                &cfg.specialist_provider,
                Some(TriadRole::Specialist.gas_town_role()),
                &esc_note,
                "auto_escalation",
                false,
                true,
            );
            let _ = beads::add_label(root_ws, bead_id, "escalated");
            if !cfg
                .orchestrator_provider
                .eq_ignore_ascii_case(&cfg.specialist_provider)
            {
                let _ = beads::send_mail(
                    root_ws,
                    "convoy-runner",
                    &cfg.orchestrator_provider,
                    &format!("Escalated {bead_id} to {}", cfg.specialist_provider),
                    &esc_note,
                    Some(bead_id),
                );
            }
            if let Some(policy_state) = app.try_state::<BeadsPolicyState>() {
                policy_state.record_escalation(
                    app,
                    bead_id,
                    provider_used,
                    &cfg.specialist_provider,
                );
            }
        } else {
            let stopped_now = runs
                .lock()
                .ok()
                .and_then(|map| map.get(key).map(|rt| rt.stop.load(Ordering::Relaxed)))
                .unwrap_or(false);
            let _ = beads::release_bead(root_ws, bead_id);
            if !stopped_now && is_chat {
                let _ = beads::add_label(root_ws, bead_id, "convoy-failed");
                let fail_summary = format!(
                    "Failed: {}",
                    error
                        .as_deref()
                        .unwrap_or("Orchestrator worker failed.")
                        .chars()
                        .take(400)
                        .collect::<String>()
                );
                let _ = beads::close_bead(root_ws, bead_id, Some(&fail_summary), false);
            }
        }
    }

    emit_beads_changed(app, &ws_str);

    let updated_view = runs.lock().ok().and_then(|mut map| {
        let rt = map.get_mut(key)?;
        let now = Utc::now().to_rfc3339();
        let stopped = !ok && rt.stop.load(Ordering::Relaxed);
        rt.worker_cancels.remove(agent_id);
        rt.active_pids.remove(agent_id);
        rt.temp_prompt_files.remove(agent_id);
        if ok {
            rt.view.completed_count += 1;
            if let Some(out) = handoff_outcome {
                rt.view.handed_off_count += out.staged_count;
            }
        } else if escalated {
            rt.view.escalated_count += 1;
        } else if !stopped {
            rt.view.failed_count += 1;
        }
        if let Some(w) = rt
            .view
            .workers
            .iter_mut()
            .rev()
            .find(|w| w.agent_id == agent_id)
        {
            w.status = if stopped {
                "stopped".into()
            } else if ok {
                "done".into()
            } else {
                "failed".into()
            };
            w.phase = if stopped {
                "stopped".into()
            } else if escalated {
                "escalated".into()
            } else if ok {
                if let Some(out) = handoff_outcome.filter(|o| o.staged_count > 0) {
                    if out.waiting_peer {
                        "waiting_peer".into()
                    } else {
                        "handed_off".into()
                    }
                } else {
                    "done".into()
                }
            } else {
                "failed".into()
            };
            if escalated {
                w.handed_off_to = escalation_target.clone();
            } else if let Some(out) = handoff_outcome.filter(|o| o.staged_count > 0) {
                w.handed_off_to = out.handed_off_to.clone();
            }
            w.finished_at = Some(now.clone());
            w.last_activity_at = now.clone();
            w.is_silent = false;
            w.active_tool = None;
            w.active_tool_detail = None;
            w.summary = summary;
            w.error = error.clone();
            w.last_line = if ok {
                "Completed cleanly.".into()
            } else if escalated {
                format!(
                    "Escalated to {}.",
                    escalation_target.as_deref().unwrap_or("specialist")
                )
            } else {
                error.unwrap_or_else(|| "Failed.".into())
            };
        }
        rt.view.active_count = rt
            .view
            .workers
            .iter()
            .filter(|w| w.status == "running")
            .count();
        rt.view.last_activity_at = now;
        Some(rt.view.clone())
    });
    if let Some(view) = updated_view {
        emit_convoy_update(app, &view);
    }
    (ok, escalated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::beads::Dependency;

    #[test]
    fn worker_changes_only_affect_future_dispatches() {
        let mut view = ConvoyRunView {
            run_id: "a".into(),
            workspace: "ws".into(),
            convoy_id: None,
            provider: "claude".into(),
            options: RunOptions::default(),
            triad_routing: false,
            max_parallel: 2,
            isolate_worktrees: false,
            auto_close: false,
            status: "paused".into(),
            started_at: String::new(),
            finished_at: None,
            completed_count: 0,
            failed_count: 0,
            active_count: 0,
            escalated_count: 0,
            handed_off_count: 0,
            last_activity_at: String::new(),
            workers: vec![],
            waves: vec![],
        };
        let old = (view.provider.clone(), view.options.clone());
        let options = RunOptions {
            model: "test-model".into(),
            reasoning: String::new(),
        };
        assert!(view
            .switch_model("stale", "codex", options.clone())
            .is_err());
        assert!(view.switch_model("a", "unknown", options.clone()).is_err());
        assert_eq!(view.provider, "claude");
        view.switch_model("a", "codex", options.clone()).unwrap();
        assert_eq!(view.options, options);
        assert_eq!(view.provider, "codex");
        assert_eq!(old, ("claude".to_string(), RunOptions::default()));
        view.status = "stopping".into();
        assert!(view
            .switch_model("a", "claude", RunOptions::default())
            .is_err());
    }

    fn sample_bead(id: &str, kind: BeadKind, parent: Option<&str>, blocks: &[&str]) -> Bead {
        Bead {
            id: id.into(),
            title: format!("Task {id}"),
            description: String::new(),
            kind,
            status: BeadStatus::Open,
            priority: 2,
            parent_id: parent.map(str::to_owned),
            assignee: None,
            labels: Vec::new(),
            deps: blocks
                .iter()
                .map(|t| Dependency {
                    target_id: (*t).into(),
                    kind: DepKind::Blocks,
                })
                .collect(),
            notes: Vec::new(),
            handoffs: Vec::new(),
            close_summary: None,
            compacted: false,
            created_at: "2026-12-15T00:00:00Z".into(),
            updated_at: "2026-12-15T00:00:00Z".into(),
            closed_at: None,
        }
    }

    #[test]
    fn computes_topological_dag_waves_and_scopes_to_convoy() {
        let beads = vec![
            sample_bead("vb-epic", BeadKind::Convoy, None, &[]),
            sample_bead("vb-1", BeadKind::Task, Some("vb-epic"), &[]),
            sample_bead("vb-2", BeadKind::Task, Some("vb-epic"), &["vb-1"]),
            sample_bead("vb-3", BeadKind::Task, Some("vb-epic"), &["vb-1"]),
            sample_bead("vb-4", BeadKind::Task, Some("vb-epic"), &["vb-2", "vb-3"]),
            sample_bead("vb-other", BeadKind::Task, None, &[]),
        ];

        let scoped = compute_dag_waves(&beads, Some("vb-epic"));
        assert_eq!(scoped.len(), 3);
        assert_eq!(scoped[0].wave, 1);
        assert_eq!(scoped[0].nodes.len(), 1);
        assert_eq!(scoped[0].nodes[0].id, "vb-1");

        assert_eq!(scoped[1].wave, 2);
        assert_eq!(scoped[1].nodes.len(), 2);

        assert_eq!(scoped[2].wave, 3);
        assert_eq!(scoped[2].nodes.len(), 1);
        assert_eq!(scoped[2].nodes[0].id, "vb-4");

        // Unscoped includes vb-other in wave 1.
        let all = compute_dag_waves(&beads, None);
        assert_eq!(all[0].nodes.len(), 2);
    }

    #[test]
    fn parallelism_report_flags_serial_chains_and_serial_shared_mode() {
        let chain = vec![
            sample_bead("vb-1", BeadKind::Task, None, &[]),
            sample_bead("vb-2", BeadKind::Task, None, &["vb-1"]),
            sample_bead("vb-3", BeadKind::Task, None, &["vb-2"]),
            sample_bead("vb-4", BeadKind::Task, None, &["vb-3"]),
        ];
        let report = parallelism_report(&compute_dag_waves(&chain, None), 4, true);
        assert_eq!(report["widest_wave"], 1);
        assert_eq!(report["critical_path"], 4);
        let warnings = report["warnings"].as_array().unwrap();
        assert!(warnings[0].as_str().unwrap().starts_with("Serial chain"));

        let serial_shared = parallelism_report(&compute_dag_waves(&chain, None), 1, false);
        assert!(serial_shared["warnings"][0]
            .as_str()
            .unwrap()
            .starts_with("Shared-workspace serial mode"));

        // Contract -> 3 parallel streams -> verify uses the slots: no warnings.
        let fan_out = vec![
            sample_bead("vb-1", BeadKind::Task, None, &[]),
            sample_bead("vb-2", BeadKind::Task, None, &["vb-1"]),
            sample_bead("vb-3", BeadKind::Task, None, &["vb-1"]),
            sample_bead("vb-4", BeadKind::Task, None, &["vb-1"]),
            sample_bead("vb-5", BeadKind::Task, None, &["vb-2", "vb-3", "vb-4"]),
        ];
        let report = parallelism_report(&compute_dag_waves(&fan_out, None), 4, true);
        assert_eq!(report["widest_wave"], 3);
        assert!(report["warnings"].as_array().unwrap().is_empty());
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    #[test]
    fn dependent_worktrees_stack_on_predecessor_commits() {
        let root = std::env::temp_dir().join(format!(
            "velum-convoy-stack-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.email", "test@velum.local"]);
        git(&repo, &["config", "user.name", "Velum Test"]);
        std::fs::write(repo.join("README.md"), "hi\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        // MCP scopes hand the runner canonical (`\\?\` on Windows) paths; the
        // runner must cope with them end to end.
        let ws = std::fs::canonicalize(&repo).unwrap();

        let a = sample_bead("vb-a", BeadKind::Task, None, &[]);
        let b = sample_bead("vb-b", BeadKind::Task, None, &[]);
        let wt_a = provision_worker_worktree(&ws, &a).unwrap();
        let wt_b = provision_worker_worktree(&ws, &b).unwrap();
        assert!(wt_a.stacked_on.is_empty());
        std::fs::write(wt_a.path.join("a.txt"), "a\n").unwrap();
        std::fs::write(wt_b.path.join("b.txt"), "b\n").unwrap();
        assert!(worktrees::commit_all(&wt_a.path, "a").unwrap().is_some());
        assert!(worktrees::commit_all(&wt_b.path, "b").unwrap().is_some());

        // Fan-in task depends on both and sees both predecessors' work.
        let c = sample_bead("vb-c", BeadKind::Task, None, &["vb-a", "vb-b"]);
        let wt_c = provision_worker_worktree(&ws, &c).unwrap();
        assert!(wt_c.path.join("a.txt").is_file() && wt_c.path.join("b.txt").is_file());
        assert_eq!(wt_c.stacked_on, vec!["velum/bead-vb-a", "velum/bead-vb-b"]);
        assert!(wt_c.conflicts.is_empty());
        assert!(wt_c.prompt_note().unwrap().contains("velum/bead-vb-a"));

        // An empty branch left by an earlier failed attempt is recycled onto
        // the predecessor instead of starting from a stale commit.
        git(&repo, &["branch", "velum/bead-vb-d", "main"]);
        let d = sample_bead("vb-d", BeadKind::Task, None, &["vb-a"]);
        let wt_d = provision_worker_worktree(&ws, &d).unwrap();
        assert!(wt_d.path.join("a.txt").is_file());
        let _ = std::fs::remove_dir_all(&root);
    }
}
