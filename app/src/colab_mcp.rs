//! In-process Google Colab & Jupyter MCP tool bridge (`colab_*`) with enforced
//! credit-conservation guardrails.
//!
//! Exposes VelumCode's live Node.js `ExtHostManager` (running `Google.colab`)
//! and workspace `.ipynb` notebook operations to every AI provider CLI via
//! `velum_code_lib::tool_bridge`.
//!
//! Credit-conservation guardrails enforced in Rust (not left to the LLM):
//! - **Pre-Flight Local Validation:** Validates scripts, uploads, image headers,
//!   and workspace output paths before booting any Colab runtime (0 CCUs wasted).
//! - **Single-Flight GPU Lock:** Serializes GPU provisioning/execution so parallel
//!   providers or sub-agents cannot spin up duplicate Colab VMs.
//! - **Batch Coalescing Window:** Merges concurrent `colab_run_ephemeral` calls
//!   targeting the same accelerator + cache profile into ONE Colab VM boot.
//! - **Persistent Drive Cache Bootstrap:** Unpacks cached venv tarballs and sets
//!   `HF_HOME`/`TORCH_HOME`/`PIP_CACHE_DIR` on Google Drive (~20s warm start).
//! - **Guaranteed Dual Teardown:** Tears down ephemeral runtimes in `finally`
//!   using `colab.removeServer` plus an in-kernel `runtime.unassign()` fallback.
//! - **Enforced Idle Auto-Shutdown Reaper + Shutdown-on-Exit:** Terminates idle
//!   Colab runtimes automatically after the configured timeout and on app quit.
use std::collections::{HashMap, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures::channel::mpsc as futures_mpsc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::ext_host::{self, ExtHostManager};
use crate::extensions;
use crate::jupyter::{self, MimeBundle, NotebookOutput};
use crate::notebook::{self, CellKind, NotebookCellData, NotebookDoc};

const MAX_UPLOAD_BYTES: u64 = 24 * 1024 * 1024;
const MAX_SCRIPT_BYTES: u64 = 256 * 1024;
const MAX_EPHEMERAL_SCRIPT_BYTES: u64 = 512 * 1024;
const MAX_EXEC_OUTPUT_CHARS: usize = 32_768;
const MAX_RECENT_RUNS: usize = 16;
const MAX_EPHEMERAL_JOBS: usize = 32;
const DEFAULT_DRIVE_CACHE_ROOT: &str = "/content/drive/MyDrive/velum_colab_cache";
const DEFAULT_IDLE_SHUTDOWN_SECS: u64 = 300;
const DEFAULT_COALESCE_SECS: u64 = 5;
const DEFAULT_ACCELERATOR: &str = "T4";

static ACTIVE_COLAB_BRIDGE: OnceLock<Mutex<Option<Arc<ColabMcpBridge>>>> = OnceLock::new();

fn active_bridge_slot() -> &'static Mutex<Option<Arc<ColabMcpBridge>>> {
    ACTIVE_COLAB_BRIDGE.get_or_init(|| Mutex::new(None))
}

/// Registers the desktop shell's live `ColabMcpBridge` so `shutdown_active_on_exit`
/// can cleanly stop the reaper and unassign running Colab runtimes on app quit.
pub fn register_active_bridge(bridge: &Arc<ColabMcpBridge>) {
    if let Ok(mut slot) = active_bridge_slot().lock() {
        *slot = Some(bridge.clone());
    }
}

/// Stops the idle reaper and (if `shutdown_on_exit` is enabled) terminates any
/// assigned Google Colab runtimes before VelumCode exits.
pub fn shutdown_active_on_exit() {
    let bridge = active_bridge_slot()
        .lock()
        .ok()
        .and_then(|mut slot| slot.take());
    if let Some(bridge) = bridge {
        bridge.shutdown_for_app_exit();
    }
}

/// Persisted credit-conservation & caching guardrails for Google Colab.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ColabGuardrailsConfig {
    /// Terminate idle Colab runtimes automatically after this many seconds (0 = off).
    pub idle_shutdown_secs: u64,
    /// Allow only one Colab runtime to be provisioned/used at a time across all providers.
    pub single_flight: bool,
    /// Coalescing window (seconds) to merge concurrent `colab_run_ephemeral` calls into one boot.
    pub batch_coalesce_secs: u64,
    /// Automatically terminate assigned Colab runtimes when closing VelumCode.
    pub shutdown_on_exit: bool,
    /// Google Drive cache root inside Colab (`/content/drive/MyDrive/...`).
    pub drive_cache_root: String,
    /// Default accelerator for `colab_run_ephemeral` when omitted (`CPU`, `T4`, `L4`, `A100`, `TPU`).
    pub default_accelerator: String,
}

impl Default for ColabGuardrailsConfig {
    fn default() -> Self {
        Self {
            idle_shutdown_secs: DEFAULT_IDLE_SHUTDOWN_SECS,
            single_flight: true,
            batch_coalesce_secs: DEFAULT_COALESCE_SECS,
            shutdown_on_exit: true,
            drive_cache_root: DEFAULT_DRIVE_CACHE_ROOT.to_owned(),
            default_accelerator: DEFAULT_ACCELERATOR.to_owned(),
        }
    }
}

impl ColabGuardrailsConfig {
    pub fn sanitized(mut self) -> Self {
        self.batch_coalesce_secs = self.batch_coalesce_secs.min(30);
        if self.idle_shutdown_secs > 0 && self.idle_shutdown_secs < 60 {
            self.idle_shutdown_secs = 60;
        }
        let root = self.drive_cache_root.trim();
        if root.is_empty()
            || !root.starts_with("/content/drive/")
            || root.contains("..")
            || root.chars().any(char::is_control)
        {
            self.drive_cache_root = DEFAULT_DRIVE_CACHE_ROOT.to_owned();
        } else {
            self.drive_cache_root = root.trim_end_matches('/').to_owned();
        }
        let acc = normalize_accelerator(&self.default_accelerator);
        self.default_accelerator = if acc.is_empty() {
            DEFAULT_ACCELERATOR.to_owned()
        } else {
            acc
        };
        self
    }
}

/// Telemetry record for one ephemeral run, cache build, or auto-shutdown event.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ColabRunRecord {
    pub id: String,
    pub kind: String,
    pub accelerator: String,
    pub high_ram: bool,
    pub cache_profile: Option<String>,
    pub batch_size: usize,
    pub boots_saved: usize,
    pub status: String,
    pub phase: String,
    pub runtime_terminated: bool,
    pub elapsed_ms: u64,
    pub started_at_unix: u64,
    pub summary: String,
}

/// Snapshot of live credit-conservation telemetry rendered in the GPUI Colab Hub
/// and returned by `colab_policy`.
#[derive(Clone, Debug, Serialize)]
pub struct ColabTelemetrySnapshot {
    pub config: ColabGuardrailsConfig,
    pub in_flight_ops: usize,
    pub active_phase: Option<String>,
    pub idle_elapsed_secs: Option<u64>,
    pub idle_remaining_secs: Option<u64>,
    pub has_tracked_runtime: bool,
    pub auto_shutdowns: u64,
    pub boots_saved_total: u64,
    pub ephemeral_runs_total: u64,
    pub recent_runs: Vec<ColabRunRecord>,
}

/// Event emitted to the GPUI shell when Colab state or auto-shutdown changes.
#[derive(Clone, Debug)]
pub enum ColabUiEvent {
    Changed,
    AutoShutdown { labels: Vec<String> },
}

#[derive(Clone, Debug)]
struct ServerRef {
    collection_id: String,
    server_id: String,
    label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct CoalesceKey {
    accelerator: String,
    high_ram: bool,
    mount_drive: bool,
    cache_profile: Option<String>,
}

#[derive(Clone, Debug)]
struct UploadSpec {
    local_rel: String,
    local_abs: PathBuf,
    remote_path: String,
}

#[derive(Clone, Debug)]
struct DownloadSpec {
    remote_path: String,
    local_rel: String,
    local_abs: PathBuf,
    optional: bool,
}

#[derive(Clone, Debug)]
struct ValidatedEphemeralRequest {
    code: String,
    accelerator: String,
    high_ram: bool,
    mount_drive: bool,
    cache_profile: Option<String>,
    pip_packages: Vec<String>,
    upload_files: Vec<UploadSpec>,
    download_files: Vec<DownloadSpec>,
    jobs: Option<Value>,
    coalesce_secs: u64,
    timeout_sec: u64,
    keep_alive: bool,
    alias: Option<String>,
}

#[derive(Clone, Debug)]
struct ValidatedCacheSetupRequest {
    profile: String,
    accelerator: String,
    high_ram: bool,
    pip_packages: Vec<String>,
    apt_packages: Vec<String>,
    hf_models: Vec<String>,
    setup_code: Option<String>,
    timeout_sec: u64,
}

struct PendingBatchItem {
    req: ValidatedEphemeralRequest,
    reply_tx: std::sync::mpsc::Sender<Result<Value, String>>,
    async_job_id: Option<String>,
}

struct CoalesceBucket {
    items: Vec<PendingBatchItem>,
}

#[derive(Clone, Debug, Serialize)]
struct EphemeralJobState {
    job_id: String,
    kind: String,
    status: String,
    phase: String,
    accelerator: String,
    high_ram: bool,
    cache_profile: Option<String>,
    ok: bool,
    runtime_terminated: bool,
    started_at_unix: u64,
    elapsed_ms: u64,
    result: Option<Value>,
    error: Option<String>,
}

struct TelemetryInner {
    active_phase: Option<String>,
    last_activity: Instant,
    has_tracked_runtime: bool,
    auto_shutdowns: u64,
    boots_saved_total: u64,
    ephemeral_runs_total: u64,
    recent_runs: VecDeque<ColabRunRecord>,
}

impl Default for TelemetryInner {
    fn default() -> Self {
        Self {
            active_phase: None,
            last_activity: Instant::now(),
            has_tracked_runtime: false,
            auto_shutdowns: 0,
            boots_saved_total: 0,
            ephemeral_runs_total: 0,
            recent_runs: VecDeque::with_capacity(MAX_RECENT_RUNS),
        }
    }
}

/// Thread-safe controller backing all `colab_*` MCP tools and credit guardrails.
pub struct ColabMcpBridge {
    ext_host: Arc<ExtHostManager>,
    active_server: Mutex<Option<(String, String)>>,
    config: Mutex<ColabGuardrailsConfig>,
    gpu_flight: Mutex<()>,
    in_flight_ops: AtomicUsize,
    coalesce_buckets: Mutex<HashMap<CoalesceKey, CoalesceBucket>>,
    coalesce_cv: Condvar,
    telemetry: Mutex<TelemetryInner>,
    ephemeral_jobs: Mutex<HashMap<String, EphemeralJobState>>,
    next_job_seq: AtomicU64,
    reaper_stop: AtomicBool,
    reaper_lock: Mutex<()>,
    reaper_cv: Condvar,
    ui_tx: futures_mpsc::UnboundedSender<ColabUiEvent>,
}

struct InFlightGuard<'a> {
    bridge: &'a ColabMcpBridge,
}

impl<'a> InFlightGuard<'a> {
    fn enter(bridge: &'a ColabMcpBridge, phase: Option<&str>) -> Self {
        bridge.in_flight_ops.fetch_add(1, Ordering::AcqRel);
        bridge.touch_activity(phase);
        Self { bridge }
    }
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        let prev = self.bridge.in_flight_ops.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            self.bridge.clear_active_phase();
        } else {
            self.bridge.touch_activity(None);
        }
    }
}

impl ColabMcpBridge {
    pub fn new(
        ext_host: Arc<ExtHostManager>,
    ) -> (Arc<Self>, futures_mpsc::UnboundedReceiver<ColabUiEvent>) {
        let (ui_tx, ui_rx) = futures_mpsc::unbounded();
        let bridge = Arc::new(Self {
            ext_host,
            active_server: Mutex::new(None),
            config: Mutex::new(ColabGuardrailsConfig::default()),
            gpu_flight: Mutex::new(()),
            in_flight_ops: AtomicUsize::new(0),
            coalesce_buckets: Mutex::new(HashMap::new()),
            coalesce_cv: Condvar::new(),
            telemetry: Mutex::new(TelemetryInner::default()),
            ephemeral_jobs: Mutex::new(HashMap::new()),
            next_job_seq: AtomicU64::new(1),
            reaper_stop: AtomicBool::new(false),
            reaper_lock: Mutex::new(()),
            reaper_cv: Condvar::new(),
            ui_tx,
        });
        bridge.spawn_idle_reaper();
        (bridge, ui_rx)
    }

    fn emit_ui(&self, ev: ColabUiEvent) {
        let _ = self.ui_tx.unbounded_send(ev);
    }

    pub fn config(&self) -> ColabGuardrailsConfig {
        self.config.lock().map(|c| c.clone()).unwrap_or_default()
    }

    pub fn set_config(&self, cfg: ColabGuardrailsConfig) {
        let clean = cfg.sanitized();
        if let Ok(mut slot) = self.config.lock() {
            *slot = clean;
        }
        self.reaper_cv.notify_all();
        self.emit_ui(ColabUiEvent::Changed);
    }

    pub fn telemetry_snapshot(&self) -> ColabTelemetrySnapshot {
        let cfg = self.config();
        let in_flight = self.in_flight_ops.load(Ordering::Acquire);
        let guard = self.telemetry.lock().unwrap_or_else(|p| p.into_inner());
        let (idle_elapsed_secs, idle_remaining_secs) =
            if guard.has_tracked_runtime && in_flight == 0 {
                let elapsed = guard.last_activity.elapsed().as_secs();
                let rem = if cfg.idle_shutdown_secs > 0 {
                    Some(cfg.idle_shutdown_secs.saturating_sub(elapsed))
                } else {
                    None
                };
                (Some(elapsed), rem)
            } else {
                (None, None)
            };
        ColabTelemetrySnapshot {
            config: cfg,
            in_flight_ops: in_flight,
            active_phase: guard.active_phase.clone(),
            idle_elapsed_secs,
            idle_remaining_secs,
            has_tracked_runtime: guard.has_tracked_runtime,
            auto_shutdowns: guard.auto_shutdowns,
            boots_saved_total: guard.boots_saved_total,
            ephemeral_runs_total: guard.ephemeral_runs_total,
            recent_runs: guard.recent_runs.iter().cloned().collect(),
        }
    }

    fn touch_activity(&self, phase: Option<&str>) {
        if let Ok(mut t) = self.telemetry.lock() {
            t.last_activity = Instant::now();
            if let Some(p) = phase {
                t.active_phase = Some(p.to_owned());
            }
        }
        if phase.is_some() {
            self.emit_ui(ColabUiEvent::Changed);
        }
    }

    fn set_phase(&self, phase: &str) {
        if let Ok(mut t) = self.telemetry.lock() {
            t.last_activity = Instant::now();
            t.active_phase = Some(phase.to_owned());
        }
        self.emit_ui(ColabUiEvent::Changed);
    }

    fn clear_active_phase(&self) {
        if let Ok(mut t) = self.telemetry.lock() {
            t.last_activity = Instant::now();
            t.active_phase = None;
        }
        self.emit_ui(ColabUiEvent::Changed);
    }

    fn mark_runtime_tracked(&self, tracked: bool) {
        let mut changed = false;
        if let Ok(mut t) = self.telemetry.lock() {
            if t.has_tracked_runtime != tracked {
                t.has_tracked_runtime = tracked;
                changed = true;
            }
            t.last_activity = Instant::now();
        }
        if tracked {
            self.reaper_cv.notify_all();
        }
        if changed {
            self.emit_ui(ColabUiEvent::Changed);
        }
    }

    fn record_run(&self, record: ColabRunRecord) {
        if let Ok(mut t) = self.telemetry.lock() {
            if record.kind == "ephemeral" {
                t.ephemeral_runs_total = t.ephemeral_runs_total.saturating_add(1);
                t.boots_saved_total = t
                    .boots_saved_total
                    .saturating_add(record.boots_saved as u64);
            } else if record.kind == "auto_shutdown" {
                t.auto_shutdowns = t.auto_shutdowns.saturating_add(1);
            }
            t.recent_runs.push_front(record);
            while t.recent_runs.len() > MAX_RECENT_RUNS {
                t.recent_runs.pop_back();
            }
        }
        self.emit_ui(ColabUiEvent::Changed);
    }

    /// Syncs the default server used by MCP tools when the user attaches a
    /// Colab / Jupyter runtime in the GPUI Colab Hub or Kernel Picker.
    pub fn set_active_server(&self, collection_id: String, server_id: String) {
        if let Ok(mut slot) = self.active_server.lock() {
            *slot = Some((collection_id, server_id));
        }
        self.mark_runtime_tracked(true);
    }

    pub fn clear_active_server(&self) {
        if let Ok(mut slot) = self.active_server.lock() {
            *slot = None;
        }
        self.emit_ui(ColabUiEvent::Changed);
    }

    /// Updates tracked-runtime awareness from GPUI kernel listing refreshes.
    pub fn sync_known_server_count(&self, count: usize) {
        self.mark_runtime_tracked(count > 0);
    }

    /// Terminates one assigned runtime by server_id or label (used by Colab Hub UI).
    pub fn terminate_server_blocking(&self, server_id_or_label: &str) -> Result<Value, String> {
        self.tool_remove_server(&json!({ "server_id": server_id_or_label }))
    }

    /// Terminates all assigned runtimes immediately (used by Colab Hub UI and app exit).
    pub fn terminate_all_servers_blocking(&self) -> Result<Value, String> {
        self.tool_terminate_all()
    }

    /// Stops the idle reaper and terminates any running Colab VMs if `shutdown_on_exit` is set.
    pub fn shutdown_for_app_exit(&self) {
        self.reaper_stop.store(true, Ordering::Release);
        self.reaper_cv.notify_all();
        self.coalesce_cv.notify_all();
        let cfg = self.config();
        if !cfg.shutdown_on_exit || !self.ext_host.is_running() {
            return;
        }
        let _ = self.terminate_all_servers_blocking();
    }

    fn spawn_idle_reaper(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let _ = std::thread::Builder::new()
            .name("velum-colab-idle-reaper".into())
            .spawn(move || {
                let mut tick: u64 = 0;
                loop {
                    let Some(bridge) = weak.upgrade() else {
                        break;
                    };
                    if bridge.reaper_stop.load(Ordering::Acquire) {
                        break;
                    }
                    {
                        let guard = bridge.reaper_lock.lock().unwrap_or_else(|p| p.into_inner());
                        let _ = bridge
                            .reaper_cv
                            .wait_timeout(guard, Duration::from_secs(15));
                    }
                    if bridge.reaper_stop.load(Ordering::Acquire) {
                        break;
                    }
                    tick = tick.wrapping_add(1);
                    bridge.reaper_tick(tick);
                }
            });
    }

    fn reaper_tick(&self, tick: u64) {
        let cfg = self.config();
        if cfg.idle_shutdown_secs == 0 {
            return;
        }
        if !self.ext_host.is_running() {
            return;
        }
        if self.in_flight_ops.load(Ordering::Acquire) > 0 {
            self.touch_activity(None);
            return;
        }
        let (tracked, idle_secs) = {
            let t = self.telemetry.lock().unwrap_or_else(|p| p.into_inner());
            (t.has_tracked_runtime, t.last_activity.elapsed().as_secs())
        };
        // Only poll Node when we know a runtime exists, or once per ~60s as a safety sweep.
        if !tracked && !tick.is_multiple_of(4) {
            return;
        }
        let Ok((status, servers)) = self.current_servers() else {
            return;
        };
        if servers.is_empty() {
            self.mark_runtime_tracked(false);
            return;
        }
        self.mark_runtime_tracked(true);

        // If any Jupyter cell or background job is running on any server, keep it alive!
        let has_busy = status
            .get("busyServers")
            .and_then(Value::as_array)
            .is_some_and(|arr| !arr.is_empty())
            || status
                .get("activeBackgroundJobs")
                .and_then(Value::as_u64)
                .unwrap_or(0)
                > 0;
        if has_busy {
            self.touch_activity(None);
            return;
        }

        if idle_secs < cfg.idle_shutdown_secs {
            // Emit light refresh so Colab Hub countdown updates when viewing it.
            self.emit_ui(ColabUiEvent::Changed);
            return;
        }

        // Acquire single-flight lock non-blockingly so we never race an active run.
        let Ok(_flight) = self.gpu_flight.try_lock() else {
            return;
        };
        if self.in_flight_ops.load(Ordering::Acquire) > 0 {
            return;
        }

        let started = Instant::now();
        let mut terminated_labels = Vec::new();
        for srv in &servers {
            if self.teardown_server_guaranteed(srv).is_ok() {
                terminated_labels.push(srv.label.clone());
            }
        }
        if !terminated_labels.is_empty() {
            self.clear_active_server();
            self.mark_runtime_tracked(false);
            self.record_run(ColabRunRecord {
                id: self.next_id("auto"),
                kind: "auto_shutdown".into(),
                accelerator: "idle".into(),
                high_ram: false,
                cache_profile: None,
                batch_size: terminated_labels.len(),
                boots_saved: 0,
                status: "terminated".into(),
                phase: "Auto-shutdown".into(),
                runtime_terminated: true,
                elapsed_ms: started.elapsed().as_millis() as u64,
                started_at_unix: unix_now(),
                summary: format!(
                    "Auto-terminated {} idle runtime(s) after {}s inactivity: {}",
                    terminated_labels.len(),
                    cfg.idle_shutdown_secs,
                    terminated_labels.join(", ")
                ),
            });
            self.emit_ui(ColabUiEvent::AutoShutdown {
                labels: terminated_labels,
            });
        }
    }

    pub fn into_handler(self: &Arc<Self>) -> crate::backend::ColabHandler {
        let this = self.clone();
        Arc::new(move |name: &str, workspace: &Path, args: &Value| {
            this.handle(name, workspace, args)
        })
    }

    pub fn handle(
        self: &Arc<Self>,
        name: &str,
        workspace: &Path,
        args: &Value,
    ) -> Result<Value, String> {
        match name {
            "colab_status" => self.tool_status(),
            "colab_policy" => self.tool_policy(),
            "colab_run_ephemeral" => self.tool_run_ephemeral(workspace, args),
            "colab_cache_setup" => self.tool_cache_setup(workspace, args),
            "colab_connect" => self.tool_connect(args),
            "colab_remove_server" => self.tool_remove_server(args),
            "colab_terminate_all" => self.tool_terminate_all(),
            "colab_exec" => self.tool_exec(workspace, args),
            "colab_poll_job" => self.tool_poll_job(args),
            "colab_interrupt" => self.tool_interrupt(args),
            "colab_restart" => self.tool_restart(args),
            "colab_list_files" => self.tool_list_files(args),
            "colab_upload_file" => self.tool_upload_file(workspace, args),
            "colab_download_file" => self.tool_download_file(workspace, args),
            "colab_delete_file" => self.tool_delete_file(args),
            "colab_notebook_read" => self.tool_notebook_read(workspace, args),
            "colab_notebook_edit" => self.tool_notebook_edit(workspace, args),
            "colab_notebook_run_cell" => self.tool_notebook_run_cell(workspace, args),
            _ => Err(format!("Unknown Colab MCP tool: {name}")),
        }
    }

    fn next_id(&self, prefix: &str) -> String {
        let seq = self.next_job_seq.fetch_add(1, Ordering::Relaxed);
        format!("{prefix}-{}-{seq}", unix_now())
    }

    fn ensure_colab_activated(&self) -> Result<bool, String> {
        let installed = extensions::load_installed();
        let mut colab_installed = false;
        let mut runtime_exts = Vec::new();
        for ext in installed {
            if !ext.can_activate_runtime() {
                continue;
            }
            if extensions::is_google_colab_id(&ext.id) {
                colab_installed = true;
            }
            runtime_exts.push(ext);
        }
        // Activate Google Colab first if present, then any other runtime extensions.
        runtime_exts.sort_by_key(|e| !extensions::is_google_colab_id(&e.id));
        for ext in runtime_exts {
            let _ = self.ext_host.activate_extension_sync(
                &ext.id,
                &ext.install_dir,
                ext.main_entry.as_deref(),
            );
        }
        Ok(colab_installed)
    }

    fn current_servers(&self) -> Result<(Value, Vec<ServerRef>), String> {
        let status = self.ext_host.colab_status_sync()?;
        let servers = status
            .get("servers")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|s| {
                        Some(ServerRef {
                            collection_id: s.get("collectionId")?.as_str()?.to_owned(),
                            server_id: s.get("id")?.as_str()?.to_owned(),
                            label: s
                                .get("label")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned(),
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        Ok((status, servers))
    }

    fn resolve_server(&self, requested: Option<&str>) -> Result<ServerRef, String> {
        let colab_installed = self.ensure_colab_activated()?;
        let (_status, servers) = self.current_servers()?;
        if servers.is_empty() {
            return Err(if colab_installed {
                "No Google Colab runtime is currently assigned. Use `colab_run_ephemeral` for zero-idle-cost execution or call `colab_connect` first.".into()
            } else {
                "No Colab/Jupyter server is connected and the `Google.colab` extension is not installed yet. Install Google Colab from VelumCode's Colab Hub first.".into()
            });
        }
        if let Some(req) = requested.map(str::trim).filter(|s| !s.is_empty()) {
            let low = req.to_ascii_lowercase();
            if let Some(exact) = servers.iter().find(|s| {
                s.server_id.eq_ignore_ascii_case(req) || s.label.eq_ignore_ascii_case(req)
            }) {
                return Ok(exact.clone());
            }
            if let Some(partial) = servers.iter().find(|s| {
                s.server_id.to_ascii_lowercase().contains(&low)
                    || s.label.to_ascii_lowercase().contains(&low)
            }) {
                return Ok(partial.clone());
            }
            let avail: Vec<String> = servers
                .iter()
                .map(|s| format!("{} ({})", s.server_id, s.label))
                .collect();
            return Err(format!(
                "No Colab server matched '{req}'. Assigned servers: {}",
                avail.join(", ")
            ));
        }

        if let Ok(slot) = self.active_server.lock() {
            if let Some((col_id, srv_id)) = slot.as_ref() {
                if let Some(found) = servers
                    .iter()
                    .find(|s| &s.collection_id == col_id && &s.server_id == srv_id)
                {
                    return Ok(found.clone());
                }
            }
        }

        if servers.len() == 1 {
            let only = servers[0].clone();
            self.set_active_server(only.collection_id.clone(), only.server_id.clone());
            return Ok(only);
        }

        let avail: Vec<String> = servers
            .iter()
            .map(|s| format!("{} ({})", s.server_id, s.label))
            .collect();
        Err(format!(
            "Multiple Colab servers are assigned; pass `server_id` or call `colab_connect` to select one. Available: {}",
            avail.join(", ")
        ))
    }

    fn tool_policy(&self) -> Result<Value, String> {
        let snap = self.telemetry_snapshot();
        serde_json::to_value(&snap).map_err(|e| format!("Failed serializing Colab policy: {e}"))
    }

    fn tool_status(&self) -> Result<Value, String> {
        let node_available = ext_host::resolve_node_binary().is_some();
        let colab_installed = self.ensure_colab_activated()?;
        let (status, servers) = self.current_servers()?;
        self.mark_runtime_tracked(!servers.is_empty());
        let active = self.active_server.lock().ok().and_then(|s| s.clone());
        let active_json = active.as_ref().and_then(|(col, sid)| {
            servers
                .iter()
                .find(|s| &s.collection_id == col && &s.server_id == sid)
                .map(|s| {
                    json!({
                        "collection_id": s.collection_id,
                        "server_id": s.server_id,
                        "label": s.label,
                    })
                })
        });
        let snap = self.telemetry_snapshot();
        Ok(json!({
            "node_available": node_available,
            "google_colab_installed": colab_installed,
            "active_server": active_json,
            "servers": status.get("servers").cloned().unwrap_or_else(|| json!([])),
            "busy_servers": status.get("busyServers").cloned().unwrap_or_else(|| json!([])),
            "active_background_jobs": status.get("activeBackgroundJobs").cloned().unwrap_or_else(|| json!(0)),
            "commands": status.get("commands").cloned().unwrap_or_else(|| json!([])),
            "status_bar": status.get("statusBar").cloned().unwrap_or_else(|| json!([])),
            "extensions": status.get("extensions").cloned().unwrap_or_else(|| json!([])),
            "guardrails": snap.config,
            "idle_remaining_secs": snap.idle_remaining_secs,
            "active_phase": snap.active_phase,
        }))
    }

    /// Provisions or attaches a Colab server (caller should hold `gpu_flight` when single_flight is active).
    fn provision_or_attach_server_inner(
        &self,
        requested_id: Option<&str>,
        accelerator: Option<&str>,
        high_ram: bool,
        replace_existing: bool,
        explicit_cmd: Option<&str>,
        alias: Option<&str>,
    ) -> Result<(ServerRef, bool, Value), String> {
        let colab_installed = self.ensure_colab_activated()?;
        let (status, servers) = self.current_servers()?;
        let cfg = self.config();

        // 1. Re-use a specific requested server ID/label.
        if let Some(req) = requested_id.map(str::trim).filter(|s| !s.is_empty()) {
            let found = self.resolve_server(Some(req))?;
            self.set_active_server(found.collection_id.clone(), found.server_id.clone());
            return Ok((found, false, status));
        }

        // 2. Re-use an already-assigned server when matching or under single-flight.
        if explicit_cmd.is_none() && !servers.is_empty() {
            if let Some(acc) = accelerator
                .map(normalize_accelerator)
                .filter(|s| !s.is_empty())
            {
                let low = acc.to_ascii_lowercase();
                if let Some(existing) = servers
                    .iter()
                    .find(|s| s.label.to_ascii_lowercase().contains(&low))
                {
                    self.set_active_server(
                        existing.collection_id.clone(),
                        existing.server_id.clone(),
                    );
                    return Ok((existing.clone(), false, status));
                }
                if cfg.single_flight {
                    if replace_existing {
                        for srv in &servers {
                            self.teardown_server_guaranteed(srv)?;
                        }
                    } else {
                        let existing_labels: Vec<&str> =
                            servers.iter().map(|s| s.label.as_str()).collect();
                        return Err(format!(
                            "Single-flight GPU lock prevented provisioning a duplicate '{acc}' runtime while another Colab runtime is active ({}). Reuse it, terminate it with `colab_remove_server`, or pass `replace_existing: true`.",
                            existing_labels.join(", ")
                        ));
                    }
                }
            } else {
                let first = &servers[0];
                self.set_active_server(first.collection_id.clone(), first.server_id.clone());
                return Ok((first.clone(), false, status));
            }
        }

        // 3. Provision a new Colab server via the extension's Jupyter commandProvider.
        let (status, _) = self.current_servers()?;
        let commands = status
            .get("commands")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if commands.is_empty() {
            return Err(if colab_installed {
                "Google.colab did not advertise any server provisioning commands. Sign into Google in VelumCode's Colab Hub first, then retry.".into()
            } else {
                "Google.colab extension is not installed. Install it from VelumCode's Colab Hub first.".into()
            });
        }

        let pick_command = |needle: &str| -> Option<(String, String)> {
            let low = needle.to_ascii_lowercase();
            commands.iter().find_map(|c| {
                let clean = c.get("cleanLabel").and_then(Value::as_str).unwrap_or("");
                let label = c.get("label").and_then(Value::as_str).unwrap_or(clean);
                if clean.to_ascii_lowercase().contains(&low)
                    || label.to_ascii_lowercase().contains(&low)
                {
                    Some((
                        c.get("collectionId")?.as_str()?.to_owned(),
                        label.to_owned(),
                    ))
                } else {
                    None
                }
            })
        };

        let (collection_id, cmd_label) = if let Some(cmd) = explicit_cmd {
            pick_command(cmd).ok_or_else(|| format!("Colab command '{cmd}' not found."))?
        } else if accelerator.is_some() || high_ram {
            pick_command("New Colab Server")
                .or_else(|| pick_command("Auto Connect"))
                .or_else(|| {
                    commands.first().and_then(|c| {
                        Some((
                            c.get("collectionId")?.as_str()?.to_owned(),
                            c.get("label")?.as_str()?.to_owned(),
                        ))
                    })
                })
                .ok_or("No Colab provisioning command available.")?
        } else {
            pick_command("Auto Connect")
                .or_else(|| pick_command("New Colab Server"))
                .or_else(|| {
                    commands.first().and_then(|c| {
                        Some((
                            c.get("collectionId")?.as_str()?.to_owned(),
                            c.get("label")?.as_str()?.to_owned(),
                        ))
                    })
                })
                .ok_or("No Colab provisioning command available.")?
        };

        let auto_pick = build_connect_auto_picks(accelerator, high_ram, alias);
        let created = self.ext_host.run_jupyter_command_sync(
            &collection_id,
            &cmd_label,
            &auto_pick,
            Duration::from_secs(180),
        )?;

        let Some(srv) = created else {
            return Err("Colab server provisioning was cancelled or did not return a runtime. If a Google sign-in or GPU picker appeared in VelumCode, complete it and retry.".into());
        };
        let srv_ref = ServerRef {
            collection_id: srv.collection_id.clone(),
            server_id: srv.id.clone(),
            label: srv.label.clone(),
        };
        self.set_active_server(srv_ref.collection_id.clone(), srv_ref.server_id.clone());
        let post_status = self.ext_host.colab_status_sync().unwrap_or(json!({}));
        Ok((srv_ref, true, post_status))
    }

    fn tool_connect(&self, args: &Value) -> Result<Value, String> {
        let _in_flight = InFlightGuard::enter(self, Some("Connecting Colab runtime…"));
        let cfg = self.config();
        let _flight = if cfg.single_flight {
            Some(self.gpu_flight.lock().unwrap_or_else(|p| p.into_inner()))
        } else {
            None
        };
        let requested_id = args.get("server_id").and_then(Value::as_str).map(str::trim);
        let accelerator = args
            .get("accelerator")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let high_ram = args
            .get("high_ram")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let replace_existing = args
            .get("replace_existing")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let explicit_cmd = args
            .get("command")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let alias = args
            .get("alias")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let (srv, provisioned_new, post_status) = self.provision_or_attach_server_inner(
            requested_id,
            accelerator,
            high_ram,
            replace_existing,
            explicit_cmd,
            alias,
        )?;
        Ok(json!({
            "connected": true,
            "provisioned_new": provisioned_new,
            "server": {
                "collection_id": srv.collection_id,
                "server_id": srv.server_id,
                "label": srv.label,
            },
            "idle_shutdown_secs": cfg.idle_shutdown_secs,
            "status_bar": post_status.get("statusBar").cloned().unwrap_or_else(|| json!([])),
        }))
    }

    /// Dual-safeguard server teardown:
    /// 1. Primary: `colab.removeServer` (calls Google Colab's `deleteSessions` + `deleteRuntime` API).
    /// 2. Fallback: in-kernel `from google.colab import runtime; runtime.unassign()` + retry `colab.removeServer`.
    fn teardown_server_guaranteed(&self, target: &ServerRef) -> Result<&'static str, String> {
        let remove_once = || -> Result<(), String> {
            let auto_pick = vec![json!({
                "kind": "quickPick",
                "titleMatch": "remove",
                "match": target.label,
                "fallbackFirst": false,
                "failOnNoMatch": false
            })];
            self.ext_host.execute_command_sync(
                "colab.removeServer",
                &[],
                &auto_pick,
                Duration::from_secs(60),
            )?;
            let _ = self
                .ext_host
                .evict_server_sync(&target.collection_id, &target.server_id);
            Ok(())
        };

        let is_still_present = || -> bool {
            self.current_servers()
                .map(|(_, servers)| {
                    servers.iter().any(|s| {
                        s.collection_id == target.collection_id && s.server_id == target.server_id
                    })
                })
                .unwrap_or(false)
        };

        let first_err = remove_once().err();
        if !is_still_present() {
            self.clear_active_if_matches(target);
            return Ok("colab.removeServer");
        }

        // Secondary safety net: unassign from inside the Python kernel directly, then retry removeServer.
        let _ = self.ext_host.execute_jupyter_sync(
            &target.collection_id,
            &target.server_id,
            "try:\n    from google.colab import runtime\n    runtime.unassign()\nexcept Exception:\n    pass\n",
            15_000,
            2048,
            false,
        );
        std::thread::sleep(Duration::from_millis(800));
        let _ = self
            .ext_host
            .evict_server_sync(&target.collection_id, &target.server_id);
        let _ = remove_once();

        if !is_still_present() {
            self.clear_active_if_matches(target);
            return Ok("runtime.unassign+removeServer");
        }

        Err(format!(
            "Colab server '{}' could not be confirmed removed ({}). Open Colab Hub to verify.",
            target.label,
            first_err.unwrap_or_else(|| "still listed after unassign".into())
        ))
    }

    fn clear_active_if_matches(&self, target: &ServerRef) {
        if let Ok(mut slot) = self.active_server.lock() {
            if slot
                .as_ref()
                .is_some_and(|(c, s)| c == &target.collection_id && s == &target.server_id)
            {
                *slot = None;
            }
        }
    }

    fn tool_remove_server(&self, args: &Value) -> Result<Value, String> {
        let _in_flight = InFlightGuard::enter(self, Some("Terminating Colab runtime…"));
        let requested = args
            .get("server_id")
            .and_then(Value::as_str)
            .or_else(|| args.get("label").and_then(Value::as_str));
        let target = self.resolve_server(requested)?;
        let method = self.teardown_server_guaranteed(&target)?;
        let remaining = self.current_servers().map(|(_, s)| s.len()).unwrap_or(0);
        self.mark_runtime_tracked(remaining > 0);
        Ok(json!({
            "removed": true,
            "server_id": target.server_id,
            "label": target.label,
            "teardown_method": method,
            "remaining_servers": remaining,
        }))
    }

    fn tool_terminate_all(&self) -> Result<Value, String> {
        let _in_flight = InFlightGuard::enter(self, Some("Stopping all Colab runtimes…"));
        let started = Instant::now();
        let _ = self.ensure_colab_activated();
        let (_status, servers) = self.current_servers()?;
        if servers.is_empty() {
            self.clear_active_server();
            self.mark_runtime_tracked(false);
            return Ok(json!({
                "terminated_count": 0,
                "terminated": [],
                "remaining_servers": 0,
            }));
        }
        let mut terminated = Vec::new();
        let mut errors = Vec::new();
        for srv in &servers {
            match self.teardown_server_guaranteed(srv) {
                Ok(method) => terminated.push(json!({
                    "server_id": srv.server_id,
                    "label": srv.label,
                    "method": method,
                })),
                Err(err) => errors.push(format!("{}: {err}", srv.label)),
            }
        }
        let remaining = self.current_servers().map(|(_, s)| s.len()).unwrap_or(0);
        self.mark_runtime_tracked(remaining > 0);
        if !terminated.is_empty() {
            self.record_run(ColabRunRecord {
                id: self.next_id("stop"),
                kind: "terminate_all".into(),
                accelerator: "all".into(),
                high_ram: false,
                cache_profile: None,
                batch_size: terminated.len(),
                boots_saved: 0,
                status: if errors.is_empty() {
                    "terminated"
                } else {
                    "partial"
                }
                .into(),
                phase: "Stopped".into(),
                runtime_terminated: remaining == 0,
                elapsed_ms: started.elapsed().as_millis() as u64,
                started_at_unix: unix_now(),
                summary: format!(
                    "Stopped {} Colab runtime(s) ({remaining} remaining).",
                    terminated.len()
                ),
            });
        }
        if !errors.is_empty() && terminated.is_empty() {
            return Err(format!(
                "Failed stopping Colab runtimes: {}",
                errors.join("; ")
            ));
        }
        Ok(json!({
            "terminated_count": terminated.len(),
            "terminated": terminated,
            "errors": errors,
            "remaining_servers": remaining,
        }))
    }

    fn register_ephemeral_job(&self, state: EphemeralJobState) {
        if let Ok(mut map) = self.ephemeral_jobs.lock() {
            if map.len() >= MAX_EPHEMERAL_JOBS {
                if let Some(evict) = map
                    .iter()
                    .find(|(_, v)| v.status != "running")
                    .map(|(k, _)| k.clone())
                {
                    map.remove(&evict);
                }
            }
            map.insert(state.job_id.clone(), state);
        }
        self.emit_ui(ColabUiEvent::Changed);
    }

    fn update_ephemeral_job_phase(&self, job_id: Option<&str>, phase: &str) {
        self.set_phase(phase);
        if let Some(jid) = job_id {
            if let Ok(mut map) = self.ephemeral_jobs.lock() {
                if let Some(job) = map.get_mut(jid) {
                    job.phase = phase.to_owned();
                    job.elapsed_ms = unix_now().saturating_sub(job.started_at_unix) * 1000;
                }
            }
        }
    }

    fn finish_ephemeral_job(&self, job_id: &str, outcome: Result<Value, String>, started: Instant) {
        if let Ok(mut map) = self.ephemeral_jobs.lock() {
            if let Some(job) = map.get_mut(job_id) {
                job.elapsed_ms = started.elapsed().as_millis() as u64;
                match outcome {
                    Ok(val) => {
                        job.ok = val.get("ok").and_then(Value::as_bool).unwrap_or(true);
                        job.runtime_terminated = val
                            .get("runtime_terminated")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        job.status = if job.ok { "completed" } else { "failed" }.into();
                        job.phase = if job.runtime_terminated {
                            "Terminated".into()
                        } else {
                            "Done".into()
                        };
                        job.result = Some(val);
                    }
                    Err(err) => {
                        job.ok = false;
                        job.status = "failed".into();
                        job.phase = "Failed".into();
                        job.error = Some(err);
                    }
                }
            }
        }
        self.emit_ui(ColabUiEvent::Changed);
    }

    fn tool_run_ephemeral(
        self: &Arc<Self>,
        workspace: &Path,
        args: &Value,
    ) -> Result<Value, String> {
        let cfg = self.config();
        // Stage 0: Strict local pre-flight validation BEFORE touching Colab (0 CCUs wasted).
        let validated = validate_ephemeral_request(
            workspace,
            args,
            &cfg.default_accelerator,
            cfg.batch_coalesce_secs,
        )?;
        let async_run = args
            .get("async_run")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        if async_run {
            let job_id = self.next_id("eph");
            self.register_ephemeral_job(EphemeralJobState {
                job_id: job_id.clone(),
                kind: "ephemeral".into(),
                status: "running".into(),
                phase: if validated.coalesce_secs > 0 {
                    format!("Coalescing ({}s)…", validated.coalesce_secs)
                } else {
                    "Queued for GPU…".into()
                },
                accelerator: validated.accelerator.clone(),
                high_ram: validated.high_ram,
                cache_profile: validated.cache_profile.clone(),
                ok: false,
                runtime_terminated: false,
                started_at_unix: unix_now(),
                elapsed_ms: 0,
                result: None,
                error: None,
            });
            let bridge = self.clone();
            let jid = job_id.clone();
            let _ = std::thread::Builder::new()
                .name(format!("velum-colab-{jid}"))
                .spawn(move || {
                    let started = Instant::now();
                    let res = bridge.submit_coalesced_ephemeral(validated, Some(jid.clone()));
                    bridge.finish_ephemeral_job(&jid, res, started);
                });
            return Ok(json!({
                "job_id": job_id,
                "status": "running",
                "async_run": true,
                "preflight_ok": true,
                "message": "Ephemeral Colab run started in background with guaranteed teardown. Poll via `colab_poll_job`.",
            }));
        }

        self.submit_coalesced_ephemeral(validated, None)
    }

    fn submit_coalesced_ephemeral(
        &self,
        req: ValidatedEphemeralRequest,
        async_job_id: Option<String>,
    ) -> Result<Value, String> {
        let _in_flight = InFlightGuard::enter(self, Some("Pre-flight passed"));
        let window_secs = req.coalesce_secs;
        let key = CoalesceKey {
            accelerator: req.accelerator.clone(),
            high_ram: req.high_ram,
            mount_drive: req.mount_drive,
            cache_profile: req.cache_profile.clone(),
        };

        if window_secs == 0 {
            let (tx, rx) = std::sync::mpsc::channel();
            let item = PendingBatchItem {
                req,
                reply_tx: tx,
                async_job_id,
            };
            self.execute_ephemeral_batch(key, vec![item]);
            return rx
                .recv()
                .unwrap_or_else(|_| Err("Ephemeral Colab batch channel closed.".into()));
        }

        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        let item = PendingBatchItem {
            req,
            reply_tx,
            async_job_id: async_job_id.clone(),
        };

        let is_leader = {
            let mut buckets = self
                .coalesce_buckets
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if let Some(bucket) = buckets.get_mut(&key) {
                bucket.items.push(item);
                false
            } else {
                buckets.insert(key.clone(), CoalesceBucket { items: vec![item] });
                true
            }
        };

        if is_leader {
            self.update_ephemeral_job_phase(
                async_job_id.as_deref(),
                &format!("Coalescing ({window_secs}s)…"),
            );
            let deadline = Instant::now() + Duration::from_secs(window_secs);
            let mut buckets = self
                .coalesce_buckets
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            loop {
                if self.reaper_stop.load(Ordering::Acquire) {
                    break;
                }
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                let (next_guard, _) = self
                    .coalesce_cv
                    .wait_timeout(buckets, deadline.saturating_duration_since(now))
                    .unwrap_or_else(|p| p.into_inner());
                buckets = next_guard;
            }
            let batch_items = buckets.remove(&key).map(|b| b.items).unwrap_or_default();
            drop(buckets);

            if !batch_items.is_empty() {
                self.execute_ephemeral_batch(key, batch_items);
            }
        } else {
            self.update_ephemeral_job_phase(
                async_job_id.as_deref(),
                "Coalesced with active GPU batch…",
            );
        }

        reply_rx
            .recv()
            .unwrap_or_else(|_| Err("Ephemeral Colab batch leader exited unexpectedly.".into()))
    }

    fn execute_ephemeral_batch(&self, key: CoalesceKey, items: Vec<PendingBatchItem>) {
        let batch_size = items.len();
        let boots_saved = batch_size.saturating_sub(1);
        let started = Instant::now();
        let started_unix = unix_now();
        let cfg = self.config();
        let any_keep_alive = items.iter().any(|it| it.req.keep_alive);
        let first_alias = items.iter().find_map(|it| it.req.alias.as_deref());

        let set_all_phase = |phase: &str| {
            self.set_phase(phase);
            for it in &items {
                if let Some(jid) = it.async_job_id.as_deref() {
                    if let Ok(mut map) = self.ephemeral_jobs.lock() {
                        if let Some(job) = map.get_mut(jid) {
                            job.phase = phase.to_owned();
                            job.elapsed_ms = started.elapsed().as_millis() as u64;
                        }
                    }
                }
            }
        };

        // Single-flight GPU mutex: guarantees at most ONE Colab VM runs at a time.
        let _flight = self.gpu_flight.lock().unwrap_or_else(|p| p.into_inner());

        set_all_phase(&format!(
            "Provisioning {} {}…",
            key.accelerator,
            if key.high_ram { "High-RAM" } else { "Standard" }
        ));

        let provision_res = self.provision_or_attach_server_inner(
            None,
            Some(&key.accelerator),
            key.high_ram,
            true, // Replace any mismatched idle server instead of spawning a second VM!
            None,
            first_alias,
        );

        let (server, provisioned_new, _) = match provision_res {
            Ok(v) => v,
            Err(err) => {
                self.record_run(ColabRunRecord {
                    id: self.next_id("run"),
                    kind: "ephemeral".into(),
                    accelerator: key.accelerator,
                    high_ram: key.high_ram,
                    cache_profile: key.cache_profile,
                    batch_size,
                    boots_saved,
                    status: "failed".into(),
                    phase: "Provision failed".into(),
                    runtime_terminated: true,
                    elapsed_ms: started.elapsed().as_millis() as u64,
                    started_at_unix: started_unix,
                    summary: err.clone(),
                });
                for it in items {
                    let _ = it.reply_tx.send(Err(err.clone()));
                }
                return;
            }
        };

        // Run Drive mount + cache unpack ONCE for the entire coalesced batch.
        let mut cache_info = Value::Null;
        let mut bootstrap_err: Option<String> = None;
        if key.mount_drive || key.cache_profile.is_some() {
            let phase_lbl = match key.cache_profile.as_deref() {
                Some(p) => format!("Mounting Drive & unpacking cache '{p}'…"),
                None => "Mounting Google Drive cache…".into(),
            };
            set_all_phase(&phase_lbl);
            let boot_py =
                build_cache_bootstrap_py(&cfg.drive_cache_root, key.cache_profile.as_deref(), true);
            match self.run_monitored_exec(&server, &boot_py, 300) {
                Ok(val) => {
                    if !val.get("ok").and_then(Value::as_bool).unwrap_or(false) {
                        bootstrap_err = Some(format!(
                            "Drive/cache bootstrap failed: {}",
                            extract_exec_error(&val)
                        ));
                    } else {
                        cache_info = parse_last_json_line(
                            val.get("stdout").and_then(Value::as_str).unwrap_or(""),
                        )
                        .unwrap_or_else(|| json!({ "bootstrapped": true }));
                    }
                }
                Err(err) => {
                    bootstrap_err = Some(format!("Drive/cache bootstrap failed: {err}"));
                }
            }
        }

        // Execute each coalesced batch item sequentially on the warm VM.
        let mut per_item_results: Vec<Result<Value, String>> = Vec::with_capacity(batch_size);
        let mut all_items_ok = bootstrap_err.is_none();

        if let Some(ref berr) = bootstrap_err {
            for _ in 0..batch_size {
                per_item_results.push(Err(berr.clone()));
            }
        } else {
            for (idx, item) in items.iter().enumerate() {
                let item_started = Instant::now();
                let item_res = self.run_single_batch_item(
                    &server,
                    idx,
                    batch_size,
                    &cfg.drive_cache_root,
                    item,
                    &set_all_phase,
                );
                if item_res
                    .as_ref()
                    .map(|v| !v.get("ok").and_then(Value::as_bool).unwrap_or(false))
                    .unwrap_or(true)
                {
                    all_items_ok = false;
                }
                per_item_results.push(item_res.map(|mut v| {
                    if let Some(obj) = v.as_object_mut() {
                        obj.insert(
                            "item_elapsed_ms".into(),
                            json!(item_started.elapsed().as_millis() as u64),
                        );
                    }
                    v
                }));
            }
        }

        // GUARANTEED TEARDOWN (try ... finally): zero idle Compute Unit burn!
        let (runtime_terminated, teardown_method, teardown_warning) = if any_keep_alive {
            self.mark_runtime_tracked(true);
            (false, "kept_alive_by_request", None)
        } else {
            set_all_phase("Terminating Colab runtime (0 idle billing)…");
            match self.teardown_server_guaranteed(&server) {
                Ok(method) => {
                    let remaining = self.current_servers().map(|(_, s)| s.len()).unwrap_or(0);
                    self.mark_runtime_tracked(remaining > 0);
                    (true, method, None)
                }
                Err(err) => (false, "failed", Some(err)),
            }
        };

        let total_elapsed_ms = started.elapsed().as_millis() as u64;
        self.record_run(ColabRunRecord {
            id: self.next_id("run"),
            kind: "ephemeral".into(),
            accelerator: key.accelerator.clone(),
            high_ram: key.high_ram,
            cache_profile: key.cache_profile.clone(),
            batch_size,
            boots_saved,
            status: if all_items_ok { "completed" } else { "failed" }.into(),
            phase: if runtime_terminated {
                "Terminated".into()
            } else if any_keep_alive {
                "Kept alive".into()
            } else {
                "Teardown warning".into()
            },
            runtime_terminated,
            elapsed_ms: total_elapsed_ms,
            started_at_unix: started_unix,
            summary: format!(
                "{} batch ({} job{}, {} boot{} saved) in {:.1}s — {}",
                key.accelerator,
                batch_size,
                if batch_size == 1 { "" } else { "s" },
                boots_saved,
                if boots_saved == 1 { "" } else { "s" },
                total_elapsed_ms as f64 / 1000.0,
                if runtime_terminated {
                    "runtime terminated"
                } else if any_keep_alive {
                    "kept alive (idle reaper armed)"
                } else {
                    "teardown warning"
                }
            ),
        });

        for (item, res) in items.into_iter().zip(per_item_results) {
            let final_res = res.map(|mut v| {
                if let Some(obj) = v.as_object_mut() {
                    obj.insert("server_id".into(), json!(server.server_id));
                    obj.insert("server_label".into(), json!(server.label));
                    obj.insert("accelerator".into(), json!(key.accelerator));
                    obj.insert("high_ram".into(), json!(key.high_ram));
                    obj.insert("provisioned_new".into(), json!(provisioned_new));
                    obj.insert("coalesced_batch_size".into(), json!(batch_size));
                    obj.insert("boots_saved".into(), json!(boots_saved));
                    obj.insert("cache".into(), cache_info.clone());
                    obj.insert("runtime_terminated".into(), json!(runtime_terminated));
                    obj.insert("teardown_method".into(), json!(teardown_method));
                    obj.insert("total_elapsed_ms".into(), json!(total_elapsed_ms));
                    if let Some(ref warn) = teardown_warning {
                        obj.insert("teardown_warning".into(), json!(warn));
                    }
                }
                v
            });
            let _ = item.reply_tx.send(final_res);
        }
    }

    fn run_single_batch_item(
        &self,
        server: &ServerRef,
        batch_index: usize,
        batch_size: usize,
        drive_cache_root: &str,
        item: &PendingBatchItem,
        set_phase: &dyn Fn(&str),
    ) -> Result<Value, String> {
        let req = &item.req;
        // 1. Batch upload validated local inputs.
        let mut uploaded = Vec::new();
        if !req.upload_files.is_empty() {
            set_phase(&format!(
                "Uploading {} file(s) ({}/{})…",
                req.upload_files.len(),
                batch_index + 1,
                batch_size
            ));
            for spec in &req.upload_files {
                let bytes = std::fs::read(&spec.local_abs)
                    .map_err(|e| format!("Failed reading '{}': {e}", spec.local_rel))?;
                let encoded = jupyter::base64_encode(&bytes);
                self.ext_host.jupyter_fs_write_sync(
                    &server.collection_id,
                    &server.server_id,
                    &spec.remote_path,
                    &encoded,
                    "base64",
                )?;
                uploaded.push(json!({
                    "local_path": spec.local_rel,
                    "remote_path": spec.remote_path,
                    "bytes": bytes.len(),
                }));
            }
        }

        // 2. Write optional `jobs` manifest to `/content/velum_jobs_manifest.json`.
        let manifest_remote = "velum_jobs_manifest.json";
        if let Some(ref jobs_val) = req.jobs {
            let manifest_json = serde_json::to_string_pretty(&json!({
                "batch_index": batch_index,
                "batch_size": batch_size,
                "output_dir": "/content/velum_out",
                "cache_root": drive_cache_root,
                "cache_profile": req.cache_profile,
                "jobs": jobs_val,
            }))
            .map_err(|e| format!("Failed serializing jobs manifest: {e}"))?;
            self.ext_host.jupyter_fs_write_sync(
                &server.collection_id,
                &server.server_id,
                manifest_remote,
                &manifest_json,
                "text",
            )?;
        }

        // 3. Prepare job environment variables & install any missing pip_packages.
        let prep_py = build_item_prep_py(
            batch_index,
            batch_size,
            drive_cache_root,
            req.cache_profile.as_deref(),
            &req.pip_packages,
        );
        let prep_res = self.run_monitored_exec(server, &prep_py, 300)?;
        if !prep_res.get("ok").and_then(Value::as_bool).unwrap_or(false) {
            return Err(format!(
                "Job environment prep failed: {}",
                extract_exec_error(&prep_res)
            ));
        }

        // 4. Execute the workload with heartbeat polling up to `timeout_sec`.
        set_phase(&format!(
            "Running on {} ({}/{})…",
            req.accelerator,
            batch_index + 1,
            batch_size
        ));
        let mut exec_res = self.run_monitored_exec(server, &req.code, req.timeout_sec)?;

        // 5. Batch download deliverables BEFORE runtime teardown!
        let mut downloaded = Vec::new();
        let mut download_errors = Vec::new();
        if !req.download_files.is_empty() {
            set_phase(&format!(
                "Downloading {} output file(s)…",
                req.download_files.len()
            ));
            for spec in &req.download_files {
                match self.download_remote_to_local(server, &spec.remote_path, &spec.local_abs) {
                    Ok(bytes) => downloaded.push(json!({
                        "remote_path": spec.remote_path,
                        "local_path": spec.local_rel,
                        "bytes_written": bytes,
                    })),
                    Err(err) if spec.optional => downloaded.push(json!({
                        "remote_path": spec.remote_path,
                        "local_path": spec.local_rel,
                        "skipped_optional": true,
                        "reason": err,
                    })),
                    Err(err) => download_errors.push(format!("{}: {err}", spec.remote_path)),
                }
            }
        }

        // 6. Read `/content/velum_result_manifest.json` if the worker produced one.
        let result_manifest = self
            .ext_host
            .jupyter_fs_read_sync(
                &server.collection_id,
                &server.server_id,
                "velum_result_manifest.json",
                "text",
            )
            .ok()
            .and_then(|v| {
                let raw = v.get("content")?.as_str()?;
                serde_json::from_str::<Value>(raw).ok()
            });

        if let Some(obj) = exec_res.as_object_mut() {
            obj.insert("uploaded_files".into(), json!(uploaded));
            obj.insert("downloaded_files".into(), json!(downloaded));
            if !download_errors.is_empty() {
                obj.insert("download_errors".into(), json!(download_errors));
                obj.insert("ok".into(), json!(false));
            }
            if let Some(rm) = result_manifest {
                obj.insert("result_manifest".into(), rm);
            }
        }
        Ok(exec_res)
    }

    /// Executes code on a Colab kernel using background job execution + 2s polling
    /// so runs up to 3600s never hit short single-RPC timeouts and always refresh
    /// the idle reaper timestamp.
    fn run_monitored_exec(
        &self,
        server: &ServerRef,
        code: &str,
        timeout_sec: u64,
    ) -> Result<Value, String> {
        let timeout_ms = timeout_sec.saturating_mul(1000).max(10_000);
        let launched = self.ext_host.execute_jupyter_sync(
            &server.collection_id,
            &server.server_id,
            code,
            timeout_ms,
            MAX_EXEC_OUTPUT_CHARS,
            true,
        )?;
        let job_id = launched
            .get("job_id")
            .and_then(Value::as_str)
            .ok_or("Colab kernel did not return a job_id for monitored execution.")?
            .to_owned();
        let deadline = Instant::now() + Duration::from_secs(timeout_sec.saturating_add(30));
        loop {
            std::thread::sleep(Duration::from_millis(1200));
            self.touch_activity(None);
            let status = self.ext_host.jupyter_job_status_sync(&job_id)?;
            let st = status
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("running");
            if st != "running" {
                return Ok(status);
            }
            if Instant::now() >= deadline || self.reaper_stop.load(Ordering::Acquire) {
                let _ = self
                    .ext_host
                    .interrupt_jupyter_sync(&server.collection_id, &server.server_id);
                return Err(format!(
                    "Colab execution timed out after {timeout_sec}s (job_id={job_id})."
                ));
            }
        }
    }

    fn download_remote_to_local(
        &self,
        server: &ServerRef,
        remote_path: &str,
        local_abs: &Path,
    ) -> Result<usize, String> {
        let data = self.ext_host.jupyter_fs_read_sync(
            &server.collection_id,
            &server.server_id,
            remote_path,
            "base64",
        )?;
        let fmt = data
            .get("format")
            .and_then(Value::as_str)
            .unwrap_or("base64");
        let content_str = data
            .get("content")
            .and_then(Value::as_str)
            .ok_or("Colab server returned non-string file content.")?;
        let bytes = if fmt == "base64" {
            if content_str.len() > (MAX_UPLOAD_BYTES as usize) * 4 / 3 + 16 {
                return Err(format!(
                    "Remote file '{remote_path}' exceeds the {} MiB download limit.",
                    MAX_UPLOAD_BYTES / (1024 * 1024)
                ));
            }
            notebook::decode_base64(content_str)
                .ok_or("Colab server returned invalid base64 file content.")?
        } else {
            if content_str.len() > MAX_UPLOAD_BYTES as usize {
                return Err(format!(
                    "Remote file '{remote_path}' exceeds the {} MiB download limit.",
                    MAX_UPLOAD_BYTES / (1024 * 1024)
                ));
            }
            content_str.as_bytes().to_vec()
        };
        if bytes.len() > MAX_UPLOAD_BYTES as usize {
            return Err(format!(
                "Remote file '{remote_path}' exceeds the {} MiB download limit.",
                MAX_UPLOAD_BYTES / (1024 * 1024)
            ));
        }
        if let Some(parent) = local_abs.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Failed creating local directory: {e}"))?;
        }
        std::fs::write(local_abs, &bytes)
            .map_err(|e| format!("Failed writing local file '{}': {e}", local_abs.display()))?;
        Ok(bytes.len())
    }

    fn tool_cache_setup(self: &Arc<Self>, workspace: &Path, args: &Value) -> Result<Value, String> {
        let validated = validate_cache_setup_request(workspace, args)?;
        let async_run = args
            .get("async_run")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        if async_run {
            let job_id = self.next_id("eph");
            self.register_ephemeral_job(EphemeralJobState {
                job_id: job_id.clone(),
                kind: "cache_setup".into(),
                status: "running".into(),
                phase: format!("Queued cache build '{}'…", validated.profile),
                accelerator: validated.accelerator.clone(),
                high_ram: validated.high_ram,
                cache_profile: Some(validated.profile.clone()),
                ok: false,
                runtime_terminated: false,
                started_at_unix: unix_now(),
                elapsed_ms: 0,
                result: None,
                error: None,
            });
            let bridge = self.clone();
            let jid = job_id.clone();
            let _ = std::thread::Builder::new()
                .name(format!("velum-colab-cache-{jid}"))
                .spawn(move || {
                    let started = Instant::now();
                    let res = bridge.execute_cache_setup(validated, Some(jid.clone()));
                    bridge.finish_ephemeral_job(&jid, res, started);
                });
            return Ok(json!({
                "job_id": job_id,
                "status": "running",
                "async_run": true,
                "message": "Drive cache setup started in background with guaranteed teardown. Poll via `colab_poll_job`.",
            }));
        }

        self.execute_cache_setup(validated, None)
    }

    fn execute_cache_setup(
        &self,
        req: ValidatedCacheSetupRequest,
        async_job_id: Option<String>,
    ) -> Result<Value, String> {
        let _in_flight = InFlightGuard::enter(self, Some("Building Colab Drive cache…"));
        let started = Instant::now();
        let started_unix = unix_now();
        let cfg = self.config();
        let _flight = self.gpu_flight.lock().unwrap_or_else(|p| p.into_inner());

        self.update_ephemeral_job_phase(
            async_job_id.as_deref(),
            &format!(
                "Provisioning {} for cache '{}'…",
                req.accelerator, req.profile
            ),
        );
        let (server, _, _) = self.provision_or_attach_server_inner(
            None,
            Some(&req.accelerator),
            req.high_ram,
            true,
            None,
            Some("vcache"),
        )?;

        self.update_ephemeral_job_phase(
            async_job_id.as_deref(),
            &format!("Installing & packing Drive cache '{}'…", req.profile),
        );
        let setup_py = build_cache_setup_py(&cfg.drive_cache_root, &req);
        let exec_outcome = self.run_monitored_exec(&server, &setup_py, req.timeout_sec);

        // GUARANTEED TEARDOWN after cache build finishes or fails.
        self.update_ephemeral_job_phase(
            async_job_id.as_deref(),
            "Terminating cache builder runtime…",
        );
        let (runtime_terminated, teardown_method, teardown_warning) =
            match self.teardown_server_guaranteed(&server) {
                Ok(m) => {
                    let remaining = self.current_servers().map(|(_, s)| s.len()).unwrap_or(0);
                    self.mark_runtime_tracked(remaining > 0);
                    (true, m, None)
                }
                Err(e) => (false, "failed", Some(e)),
            };

        let elapsed_ms = started.elapsed().as_millis() as u64;
        let ok = exec_outcome
            .as_ref()
            .map(|v| v.get("ok").and_then(Value::as_bool).unwrap_or(false))
            .unwrap_or(false);
        self.record_run(ColabRunRecord {
            id: self.next_id("cache"),
            kind: "cache_setup".into(),
            accelerator: req.accelerator.clone(),
            high_ram: req.high_ram,
            cache_profile: Some(req.profile.clone()),
            batch_size: 1,
            boots_saved: 0,
            status: if ok { "completed" } else { "failed" }.into(),
            phase: if runtime_terminated {
                "Terminated".into()
            } else {
                "Teardown warning".into()
            },
            runtime_terminated,
            elapsed_ms,
            started_at_unix: started_unix,
            summary: format!(
                "Drive cache '{}' ({}) built in {:.1}s — {}",
                req.profile,
                req.accelerator,
                elapsed_ms as f64 / 1000.0,
                if ok { "ready" } else { "failed" }
            ),
        });

        let mut res = exec_outcome?;
        let summary = parse_last_json_line(res.get("stdout").and_then(Value::as_str).unwrap_or(""));
        if let Some(obj) = res.as_object_mut() {
            obj.insert("profile".into(), json!(req.profile));
            obj.insert("drive_cache_root".into(), json!(cfg.drive_cache_root));
            obj.insert("runtime_terminated".into(), json!(runtime_terminated));
            obj.insert("teardown_method".into(), json!(teardown_method));
            obj.insert("total_elapsed_ms".into(), json!(elapsed_ms));
            if let Some(s) = summary {
                obj.insert("cache_summary".into(), s);
            }
            if let Some(w) = teardown_warning {
                obj.insert("teardown_warning".into(), json!(w));
            }
        }
        Ok(res)
    }

    fn tool_exec(&self, workspace: &Path, args: &Value) -> Result<Value, String> {
        let _in_flight = InFlightGuard::enter(self, Some("Executing on Colab…"));
        let inline_code = args.get("code").and_then(Value::as_str);
        let script_path = args.get("script_path").and_then(Value::as_str);
        let code = match (inline_code, script_path) {
            (Some(c), None) if !c.trim().is_empty() => c.to_owned(),
            (None, Some(rel)) if !rel.trim().is_empty() => {
                let path = resolve_workspace_path(workspace, rel, true)?;
                let meta = std::fs::metadata(&path)
                    .map_err(|e| format!("Cannot inspect script '{rel}': {e}"))?;
                if !meta.is_file() {
                    return Err(format!("Script path '{rel}' is not a regular file."));
                }
                if meta.len() > MAX_SCRIPT_BYTES {
                    return Err(format!(
                        "Script '{rel}' exceeds {} KiB; upload it with `colab_upload_file` or use `colab_run_ephemeral`.",
                        MAX_SCRIPT_BYTES / 1024
                    ));
                }
                std::fs::read_to_string(&path)
                    .map_err(|e| format!("Failed reading script '{rel}': {e}"))?
            }
            (Some(_), Some(_)) => {
                return Err("Provide either `code` or `script_path`, not both.".into());
            }
            _ => {
                return Err(
                    "Provide non-empty `code` or a workspace-relative `script_path`.".into(),
                );
            }
        };

        let server = self.resolve_server(args.get("server_id").and_then(Value::as_str))?;
        let background = args
            .get("background")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let timeout_ms = match args.get("timeout_sec").and_then(Value::as_u64) {
            Some(sec) => sec.saturating_mul(1000),
            None if background => 0,
            None => 120_000,
        };
        let mut res = self.ext_host.execute_jupyter_sync(
            &server.collection_id,
            &server.server_id,
            &code,
            timeout_ms,
            MAX_EXEC_OUTPUT_CHARS,
            background,
        )?;
        if let Some(obj) = res.as_object_mut() {
            obj.insert("server_id".into(), json!(server.server_id));
            obj.insert("server_label".into(), json!(server.label));
        }
        Ok(res)
    }

    fn tool_poll_job(&self, args: &Value) -> Result<Value, String> {
        self.touch_activity(None);
        let job_id = args
            .get("job_id")
            .and_then(Value::as_str)
            .ok_or("Missing required argument: job_id")?;
        if job_id.starts_with("eph-") {
            let map = self
                .ephemeral_jobs
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let job = map
                .get(job_id)
                .ok_or_else(|| format!("Unknown ephemeral Colab job: {job_id}"))?;
            let mut val =
                serde_json::to_value(job).map_err(|e| format!("Failed encoding job state: {e}"))?;
            // Bubble rendered images from nested `result` up to top level so tool_bridge returns them natively.
            if let Some(imgs) = job.result.as_ref().and_then(|r| r.get("images")).cloned() {
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("images".into(), imgs);
                }
            }
            return Ok(val);
        }
        self.ext_host.jupyter_job_status_sync(job_id)
    }

    fn tool_interrupt(&self, args: &Value) -> Result<Value, String> {
        self.touch_activity(None);
        let server = self.resolve_server(args.get("server_id").and_then(Value::as_str))?;
        self.ext_host
            .interrupt_jupyter_sync(&server.collection_id, &server.server_id)?;
        Ok(json!({
            "interrupted": true,
            "server_id": server.server_id,
            "server_label": server.label,
        }))
    }

    fn tool_restart(&self, args: &Value) -> Result<Value, String> {
        self.touch_activity(None);
        let server = self.resolve_server(args.get("server_id").and_then(Value::as_str))?;
        self.ext_host
            .restart_jupyter_sync(&server.collection_id, &server.server_id)?;
        Ok(json!({
            "restarted": true,
            "server_id": server.server_id,
            "server_label": server.label,
        }))
    }

    fn tool_list_files(&self, args: &Value) -> Result<Value, String> {
        self.touch_activity(None);
        let server = self.resolve_server(args.get("server_id").and_then(Value::as_str))?;
        let remote_path = args
            .get("remote_path")
            .and_then(Value::as_str)
            .unwrap_or("");
        let mut res = self.ext_host.jupyter_fs_list_sync(
            &server.collection_id,
            &server.server_id,
            remote_path,
        )?;
        if let Some(obj) = res.as_object_mut() {
            obj.insert("server_id".into(), json!(server.server_id));
        }
        Ok(res)
    }

    fn tool_upload_file(&self, workspace: &Path, args: &Value) -> Result<Value, String> {
        let _in_flight = InFlightGuard::enter(self, Some("Uploading to Colab…"));
        let local_rel = args
            .get("local_path")
            .and_then(Value::as_str)
            .ok_or("Missing required argument: local_path")?;
        let local_path = resolve_workspace_path(workspace, local_rel, true)?;
        let meta = std::fs::metadata(&local_path)
            .map_err(|e| format!("Cannot inspect local file '{local_rel}': {e}"))?;
        if !meta.is_file() {
            return Err(format!("Local path '{local_rel}' is not a regular file."));
        }
        if meta.len() > MAX_UPLOAD_BYTES {
            return Err(format!(
                "Local file '{local_rel}' is {} MiB (max {} MiB via Contents API). For large datasets/checkpoints, use Drive mount or download directly inside `colab_exec`.",
                meta.len() / (1024 * 1024),
                MAX_UPLOAD_BYTES / (1024 * 1024)
            ));
        }
        let remote_path = args
            .get("remote_path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                local_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("uploaded_file")
                    .to_owned()
            });
        let bytes = std::fs::read(&local_path)
            .map_err(|e| format!("Failed reading local file '{local_rel}': {e}"))?;
        let encoded = jupyter::base64_encode(&bytes);
        let server = self.resolve_server(args.get("server_id").and_then(Value::as_str))?;
        let mut res = self.ext_host.jupyter_fs_write_sync(
            &server.collection_id,
            &server.server_id,
            &remote_path,
            &encoded,
            "base64",
        )?;
        if let Some(obj) = res.as_object_mut() {
            obj.insert("local_path".into(), json!(local_rel));
            obj.insert("bytes_uploaded".into(), json!(bytes.len()));
            obj.insert("server_id".into(), json!(server.server_id));
        }
        Ok(res)
    }

    fn tool_download_file(&self, workspace: &Path, args: &Value) -> Result<Value, String> {
        let _in_flight = InFlightGuard::enter(self, Some("Downloading from Colab…"));
        let remote_path = args
            .get("remote_path")
            .and_then(Value::as_str)
            .ok_or("Missing required argument: remote_path")?;
        let local_rel = args
            .get("local_path")
            .and_then(Value::as_str)
            .ok_or("Missing required argument: local_path")?;
        let local_path = resolve_workspace_path(workspace, local_rel, false)?;
        let server = self.resolve_server(args.get("server_id").and_then(Value::as_str))?;
        let written = self.download_remote_to_local(&server, remote_path, &local_path)?;
        Ok(json!({
            "downloaded": true,
            "remote_path": remote_path,
            "local_path": local_rel,
            "bytes_written": written,
            "server_id": server.server_id,
        }))
    }

    fn tool_delete_file(&self, args: &Value) -> Result<Value, String> {
        self.touch_activity(None);
        let remote_path = args
            .get("remote_path")
            .and_then(Value::as_str)
            .ok_or("Missing required argument: remote_path")?;
        let server = self.resolve_server(args.get("server_id").and_then(Value::as_str))?;
        let mut res = self.ext_host.jupyter_fs_delete_sync(
            &server.collection_id,
            &server.server_id,
            remote_path,
        )?;
        if let Some(obj) = res.as_object_mut() {
            obj.insert("server_id".into(), json!(server.server_id));
        }
        Ok(res)
    }

    fn tool_notebook_read(&self, workspace: &Path, args: &Value) -> Result<Value, String> {
        let rel = args
            .get("path")
            .and_then(Value::as_str)
            .ok_or("Missing required argument: path")?;
        let path = resolve_notebook_path(workspace, rel, true)?;
        let raw = std::fs::read_to_string(&path)
            .map_err(|e| format!("Failed reading notebook '{rel}': {e}"))?;
        let doc = NotebookDoc::from_json_str(&raw)?;
        let include_outputs = args
            .get("include_outputs")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let cells: Vec<Value> = doc
            .cells
            .iter()
            .enumerate()
            .map(|(ix, cell)| {
                let mut item = json!({
                    "index": ix,
                    "id": cell.id,
                    "cell_type": cell.kind.as_str(),
                    "execution_count": cell.execution_count,
                    "source": cell.source,
                });
                if include_outputs {
                    item["outputs"] = json!(cell
                        .outputs
                        .iter()
                        .map(summarize_notebook_output)
                        .collect::<Vec<_>>());
                }
                item
            })
            .collect();
        Ok(json!({
            "path": rel,
            "cell_count": doc.cells.len(),
            "language": doc.language_id(),
            "cells": cells,
        }))
    }

    fn tool_notebook_edit(&self, workspace: &Path, args: &Value) -> Result<Value, String> {
        let rel = args
            .get("path")
            .and_then(Value::as_str)
            .ok_or("Missing required argument: path")?;
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .ok_or("Missing required argument: action")?;

        if action == "create" {
            let path = resolve_notebook_path(workspace, rel, false)?;
            if path.exists() {
                return Err(format!("Notebook '{rel}' already exists."));
            }
            let mut doc = NotebookDoc::default();
            if let Some(source) = args.get("source").and_then(Value::as_str) {
                let kind = args
                    .get("cell_type")
                    .and_then(Value::as_str)
                    .map(CellKind::from_nb_str)
                    .unwrap_or(CellKind::Code);
                doc.cells = vec![NotebookCellData {
                    id: "cell-1".into(),
                    kind,
                    source: source.to_owned(),
                    execution_count: None,
                    outputs: Vec::new(),
                    metadata: json!({}),
                }];
            }
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed creating notebook directory: {e}"))?;
            }
            let serialized = doc.to_json_pretty()?;
            std::fs::write(&path, serialized)
                .map_err(|e| format!("Failed writing notebook '{rel}': {e}"))?;
            return Ok(json!({
                "path": rel,
                "action": "create",
                "cell_count": doc.cells.len(),
            }));
        }

        let path = resolve_notebook_path(workspace, rel, true)?;
        let raw = std::fs::read_to_string(&path)
            .map_err(|e| format!("Failed reading notebook '{rel}': {e}"))?;
        let mut doc = NotebookDoc::from_json_str(&raw)?;
        let index = args
            .get("index")
            .and_then(Value::as_u64)
            .map(|n| n as usize);

        match action {
            "add" => {
                let kind = args
                    .get("cell_type")
                    .and_then(Value::as_str)
                    .map(CellKind::from_nb_str)
                    .unwrap_or(CellKind::Code);
                let source = args
                    .get("source")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let insert_at = index.unwrap_or(doc.cells.len()).min(doc.cells.len());
                let new_id = next_cell_id(&doc.cells);
                doc.cells.insert(
                    insert_at,
                    NotebookCellData {
                        id: new_id.clone(),
                        kind,
                        source,
                        execution_count: None,
                        outputs: Vec::new(),
                        metadata: json!({}),
                    },
                );
                let serialized = doc.to_json_pretty()?;
                std::fs::write(&path, serialized)
                    .map_err(|e| format!("Failed saving notebook '{rel}': {e}"))?;
                Ok(json!({
                    "path": rel,
                    "action": "add",
                    "index": insert_at,
                    "id": new_id,
                    "cell_count": doc.cells.len(),
                }))
            }
            "replace" => {
                let ix = index.ok_or("`replace` requires `index`.")?;
                let total = doc.cells.len();
                let cell = doc.cells.get_mut(ix).ok_or_else(|| {
                    format!("Cell index {ix} out of range (notebook has {total} cells).")
                })?;
                if let Some(source) = args.get("source").and_then(Value::as_str) {
                    cell.source = source.to_owned();
                }
                if let Some(ct) = args.get("cell_type").and_then(Value::as_str) {
                    cell.kind = CellKind::from_nb_str(ct);
                }
                let cell_id = cell.id.clone();
                let serialized = doc.to_json_pretty()?;
                std::fs::write(&path, serialized)
                    .map_err(|e| format!("Failed saving notebook '{rel}': {e}"))?;
                Ok(json!({
                    "path": rel,
                    "action": "replace",
                    "index": ix,
                    "id": cell_id,
                    "cell_count": doc.cells.len(),
                }))
            }
            "delete" => {
                let ix = index.ok_or("`delete` requires `index`.")?;
                if ix >= doc.cells.len() {
                    return Err(format!(
                        "Cell index {ix} out of range (notebook has {} cells).",
                        doc.cells.len()
                    ));
                }
                let removed = doc.cells.remove(ix);
                let serialized = doc.to_json_pretty()?;
                std::fs::write(&path, serialized)
                    .map_err(|e| format!("Failed saving notebook '{rel}': {e}"))?;
                Ok(json!({
                    "path": rel,
                    "action": "delete",
                    "removed_index": ix,
                    "removed_id": removed.id,
                    "cell_count": doc.cells.len(),
                }))
            }
            "clear_outputs" => {
                if let Some(ix) = index {
                    let total = doc.cells.len();
                    let cell = doc.cells.get_mut(ix).ok_or_else(|| {
                        format!("Cell index {ix} out of range (notebook has {total} cells).")
                    })?;
                    cell.outputs.clear();
                    cell.execution_count = None;
                } else {
                    for cell in &mut doc.cells {
                        cell.outputs.clear();
                        cell.execution_count = None;
                    }
                }
                let serialized = doc.to_json_pretty()?;
                std::fs::write(&path, serialized)
                    .map_err(|e| format!("Failed saving notebook '{rel}': {e}"))?;
                Ok(json!({
                    "path": rel,
                    "action": "clear_outputs",
                    "cell_count": doc.cells.len(),
                }))
            }
            _ => Err(format!("Unsupported notebook action: {action}")),
        }
    }

    fn tool_notebook_run_cell(&self, workspace: &Path, args: &Value) -> Result<Value, String> {
        let _in_flight = InFlightGuard::enter(self, Some("Running notebook cell on Colab…"));
        let rel = args
            .get("path")
            .and_then(Value::as_str)
            .ok_or("Missing required argument: path")?;
        let path = resolve_notebook_path(workspace, rel, true)?;
        let raw = std::fs::read_to_string(&path)
            .map_err(|e| format!("Failed reading notebook '{rel}': {e}"))?;
        let mut doc = NotebookDoc::from_json_str(&raw)?;
        if doc.cells.is_empty() {
            return Err(format!("Notebook '{rel}' has no cells."));
        }

        let run_all = args
            .get("run_all")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let target_indices: Vec<usize> = if run_all {
            doc.cells
                .iter()
                .enumerate()
                .filter(|(_, c)| c.kind == CellKind::Code)
                .map(|(i, _)| i)
                .collect()
        } else {
            let start = args
                .get("index")
                .and_then(Value::as_u64)
                .ok_or("Pass `index` (cell index) or `run_all: true`.")?
                as usize;
            let end = args
                .get("end_index")
                .and_then(Value::as_u64)
                .map(|n| n as usize)
                .unwrap_or(start);
            if start >= doc.cells.len() || end >= doc.cells.len() || end < start {
                return Err(format!(
                    "Cell range {start}..={end} out of bounds for notebook with {} cells.",
                    doc.cells.len()
                ));
            }
            (start..=end)
                .filter(|&i| doc.cells[i].kind == CellKind::Code)
                .collect()
        };

        if target_indices.is_empty() {
            return Err("No code cells matched the requested selection.".into());
        }

        let server = self.resolve_server(args.get("server_id").and_then(Value::as_str))?;
        let timeout_sec = args
            .get("timeout_sec")
            .and_then(Value::as_u64)
            .unwrap_or(120);
        let mut runs = Vec::new();
        let mut all_images: Vec<String> = Vec::new();
        let mut all_ok = true;

        for ix in target_indices {
            let source = doc.cells[ix].source.clone();
            let exec = self.ext_host.execute_jupyter_sync(
                &server.collection_id,
                &server.server_id,
                &source,
                timeout_sec.saturating_mul(1000),
                MAX_EXEC_OUTPUT_CHARS,
                false,
            )?;
            let ok = exec.get("ok").and_then(Value::as_bool).unwrap_or(false);
            let exec_count = exec.get("execution_count").and_then(Value::as_u64);
            let outputs = exec_value_to_notebook_outputs(&exec);
            doc.cells[ix].execution_count = exec_count;
            doc.cells[ix].outputs = outputs;

            if let Some(imgs) = exec.get("images").and_then(Value::as_array) {
                for img in imgs {
                    if all_images.len() >= 4 {
                        break;
                    }
                    if let Some(s) = img.as_str() {
                        all_images.push(s.to_owned());
                    }
                }
            }

            runs.push(json!({
                "index": ix,
                "id": doc.cells[ix].id,
                "ok": ok,
                "timed_out": exec.get("timed_out").and_then(Value::as_bool).unwrap_or(false),
                "execution_count": exec_count,
                "stdout": exec.get("stdout").cloned().unwrap_or(json!("")),
                "stderr": exec.get("stderr").cloned().unwrap_or(json!("")),
                "results": exec.get("results").cloned().unwrap_or(json!([])),
                "error": exec.get("error").cloned().unwrap_or(Value::Null),
            }));

            if !ok {
                all_ok = false;
                break;
            }
        }

        let serialized = doc.to_json_pretty()?;
        std::fs::write(&path, serialized)
            .map_err(|e| format!("Executed cell(s) but failed saving notebook '{rel}': {e}"))?;

        let mut response = json!({
            "path": rel,
            "server_id": server.server_id,
            "server_label": server.label,
            "ok": all_ok,
            "cells_run": runs,
        });
        if !all_images.is_empty() {
            response["images"] = json!(all_images);
        }
        Ok(response)
    }
}

impl Drop for ColabMcpBridge {
    fn drop(&mut self) {
        self.reaper_stop.store(true, Ordering::Release);
        self.reaper_cv.notify_all();
        self.coalesce_cv.notify_all();
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn normalize_accelerator(raw: &str) -> String {
    let clean: String = raw
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(24)
        .collect();
    clean.to_ascii_uppercase()
}

fn sanitize_colab_alias(raw: Option<&str>) -> String {
    let Some(s) = raw else {
        return String::new();
    };
    s.trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(10)
        .collect()
}

fn is_valid_profile_name(name: &str) -> bool {
    (1..=48).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn validate_safe_spec_token(tok: &str, label: &str) -> Result<String, String> {
    let trimmed = tok.trim();
    if trimmed.is_empty() || trimmed.len() > 160 {
        return Err(format!("Invalid {label}: must be 1..=160 characters."));
    }
    if trimmed.chars().any(char::is_control)
        || trimmed.contains(';')
        || trimmed.contains('|')
        || trimmed.contains('&')
        || trimmed.contains('`')
        || trimmed.contains("$(")
    {
        return Err(format!(
            "Invalid {label} '{trimmed}': disallowed shell characters."
        ));
    }
    Ok(trimmed.to_owned())
}

fn validate_remote_rel_path(raw: &str) -> Result<String, String> {
    let trimmed = raw
        .trim()
        .trim_start_matches("/content/")
        .trim_start_matches('/');
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return Err(format!("Invalid remote Colab path: '{raw}'."));
    }
    for seg in trimmed.split('/') {
        if seg == ".." || seg == "." {
            return Err(format!(
                "Remote Colab path '{raw}' cannot contain '.' or '..'."
            ));
        }
    }
    Ok(trimmed.to_owned())
}

fn has_image_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .is_some_and(|ext| matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp"))
}

fn validate_ephemeral_request(
    workspace: &Path,
    args: &Value,
    default_accelerator: &str,
    default_coalesce_secs: u64,
) -> Result<ValidatedEphemeralRequest, String> {
    let inline_code = args.get("code").and_then(Value::as_str);
    let script_path = args.get("script_path").and_then(Value::as_str);
    let code = match (inline_code, script_path) {
        (Some(c), None) if !c.trim().is_empty() => c.to_owned(),
        (None, Some(rel)) if !rel.trim().is_empty() => {
            let path = resolve_workspace_path(workspace, rel, true)
                .map_err(|e| format!("Pre-flight failed (0 Colab credits used): {e}"))?;
            let meta = std::fs::metadata(&path).map_err(|e| {
                format!(
                    "Pre-flight failed (0 Colab credits used): cannot inspect script '{rel}': {e}"
                )
            })?;
            if !meta.is_file() {
                return Err(format!(
                    "Pre-flight failed (0 Colab credits used): script '{rel}' is not a regular file."
                ));
            }
            if meta.len() > MAX_EPHEMERAL_SCRIPT_BYTES {
                return Err(format!(
                    "Pre-flight failed (0 Colab credits used): script '{rel}' exceeds {} KiB.",
                    MAX_EPHEMERAL_SCRIPT_BYTES / 1024
                ));
            }
            std::fs::read_to_string(&path).map_err(|e| {
                format!(
                    "Pre-flight failed (0 Colab credits used): failed reading script '{rel}': {e}"
                )
            })?
        }
        (Some(_), Some(_)) => {
            return Err("Pre-flight failed (0 Colab credits used): provide either `code` or `script_path`, not both.".into());
        }
        _ => {
            return Err("Pre-flight failed (0 Colab credits used): provide non-empty `code` or a workspace-relative `script_path`.".into());
        }
    };

    let accelerator = args
        .get("accelerator")
        .and_then(Value::as_str)
        .map(normalize_accelerator)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default_accelerator.to_owned());
    let high_ram = args
        .get("high_ram")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let cache_profile = match args
        .get("cache_profile")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(p) => {
            if !is_valid_profile_name(p) {
                return Err(format!(
                    "Pre-flight failed (0 Colab credits used): invalid cache_profile '{p}' (use 1..=48 ASCII letters, digits, '-' or '_')."
                ));
            }
            Some(p.to_owned())
        }
        None => None,
    };
    let mount_drive = args
        .get("mount_drive")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| cache_profile.is_some());

    let mut pip_packages = Vec::new();
    if let Some(arr) = args.get("pip_packages").and_then(Value::as_array) {
        for item in arr {
            let s = item.as_str().ok_or(
                "Pre-flight failed (0 Colab credits used): pip_packages entries must be strings.",
            )?;
            pip_packages.push(
                validate_safe_spec_token(s, "pip package")
                    .map_err(|e| format!("Pre-flight failed (0 Colab credits used): {e}"))?,
            );
        }
    }

    let validate_images = args
        .get("validate_images")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let mut upload_files = Vec::new();
    if let Some(arr) = args.get("upload_files").and_then(Value::as_array) {
        for entry in arr {
            let local_rel = entry
                .get("local_path")
                .and_then(Value::as_str)
                .ok_or("Pre-flight failed (0 Colab credits used): each upload_files item requires `local_path`.")?;
            let local_abs = resolve_workspace_path(workspace, local_rel, true)
                .map_err(|e| format!("Pre-flight failed (0 Colab credits used): {e}"))?;
            let meta = std::fs::metadata(&local_abs).map_err(|e| {
                format!("Pre-flight failed (0 Colab credits used): cannot inspect upload '{local_rel}': {e}")
            })?;
            if !meta.is_file() {
                return Err(format!(
                    "Pre-flight failed (0 Colab credits used): upload '{local_rel}' is not a regular file."
                ));
            }
            if meta.len() > MAX_UPLOAD_BYTES {
                return Err(format!(
                    "Pre-flight failed (0 Colab credits used): upload '{local_rel}' is {} MiB (max {} MiB via Contents API).",
                    meta.len() / (1024 * 1024),
                    MAX_UPLOAD_BYTES / (1024 * 1024)
                ));
            }
            if validate_images && has_image_extension(&local_abs) {
                image::image_dimensions(&local_abs).map_err(|e| {
                    format!(
                        "Pre-flight failed (0 Colab credits used): image '{local_rel}' is unreadable or corrupt ({e})."
                    )
                })?;
            }
            let remote_raw = entry
                .get("remote_path")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    local_abs
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("input_file")
                        .to_owned()
                });
            let remote_path = validate_remote_rel_path(&remote_raw)
                .map_err(|e| format!("Pre-flight failed (0 Colab credits used): {e}"))?;
            upload_files.push(UploadSpec {
                local_rel: local_rel.to_owned(),
                local_abs,
                remote_path,
            });
        }
    }

    let mut download_files = Vec::new();
    if let Some(arr) = args.get("download_files").and_then(Value::as_array) {
        for entry in arr {
            let remote_raw = entry
                .get("remote_path")
                .and_then(Value::as_str)
                .ok_or("Pre-flight failed (0 Colab credits used): each download_files item requires `remote_path`.")?;
            let local_rel = entry
                .get("local_path")
                .and_then(Value::as_str)
                .ok_or("Pre-flight failed (0 Colab credits used): each download_files item requires `local_path`.")?;
            let remote_path = validate_remote_rel_path(remote_raw)
                .map_err(|e| format!("Pre-flight failed (0 Colab credits used): {e}"))?;
            let local_abs = resolve_workspace_path(workspace, local_rel, false)
                .map_err(|e| format!("Pre-flight failed (0 Colab credits used): {e}"))?;
            let optional = entry
                .get("optional")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            download_files.push(DownloadSpec {
                remote_path,
                local_rel: local_rel.to_owned(),
                local_abs,
                optional,
            });
        }
    }

    let jobs = args.get("jobs").cloned().filter(|v| !v.is_null());
    let coalesce_enabled = args
        .get("coalesce")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let coalesce_secs = if !coalesce_enabled {
        0
    } else {
        args.get("coalesce_secs")
            .and_then(Value::as_u64)
            .unwrap_or(default_coalesce_secs)
            .min(30)
    };
    let timeout_sec = args
        .get("timeout_sec")
        .and_then(Value::as_u64)
        .unwrap_or(900)
        .clamp(10, 3600);
    let keep_alive = args
        .get("keep_alive")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let alias = {
        let s = sanitize_colab_alias(args.get("alias").and_then(Value::as_str));
        if s.is_empty() {
            None
        } else {
            Some(s)
        }
    };

    Ok(ValidatedEphemeralRequest {
        code,
        accelerator,
        high_ram,
        mount_drive,
        cache_profile,
        pip_packages,
        upload_files,
        download_files,
        jobs,
        coalesce_secs,
        timeout_sec,
        keep_alive,
        alias,
    })
}

fn validate_cache_setup_request(
    workspace: &Path,
    args: &Value,
) -> Result<ValidatedCacheSetupRequest, String> {
    let profile = args
        .get("profile")
        .and_then(Value::as_str)
        .map(str::trim)
        .ok_or("Pre-flight failed (0 Colab credits used): missing required `profile`.")?;
    if !is_valid_profile_name(profile) {
        return Err(format!(
            "Pre-flight failed (0 Colab credits used): invalid profile '{profile}' (use 1..=48 ASCII letters, digits, '-' or '_')."
        ));
    }
    let accelerator = args
        .get("accelerator")
        .and_then(Value::as_str)
        .map(normalize_accelerator)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "CPU".to_owned());
    let high_ram = args
        .get("high_ram")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let parse_tokens = |key: &str, label: &str| -> Result<Vec<String>, String> {
        let mut out = Vec::new();
        if let Some(arr) = args.get(key).and_then(Value::as_array) {
            for item in arr {
                let s = item.as_str().ok_or_else(|| {
                    format!(
                        "Pre-flight failed (0 Colab credits used): {key} entries must be strings."
                    )
                })?;
                out.push(
                    validate_safe_spec_token(s, label)
                        .map_err(|e| format!("Pre-flight failed (0 Colab credits used): {e}"))?,
                );
            }
        }
        Ok(out)
    };
    let pip_packages = parse_tokens("pip_packages", "pip package")?;
    let apt_packages = parse_tokens("apt_packages", "apt package")?;
    let hf_models = parse_tokens("hf_models", "HuggingFace model ID")?;

    let setup_code = match (
        args.get("setup_code").and_then(Value::as_str),
        args.get("setup_script_path").and_then(Value::as_str),
    ) {
        (Some(c), None) if !c.trim().is_empty() => Some(c.to_owned()),
        (None, Some(rel)) if !rel.trim().is_empty() => {
            let path = resolve_workspace_path(workspace, rel, true)
                .map_err(|e| format!("Pre-flight failed (0 Colab credits used): {e}"))?;
            let meta = std::fs::metadata(&path).map_err(|e| {
                format!("Pre-flight failed (0 Colab credits used): cannot inspect setup script '{rel}': {e}")
            })?;
            if !meta.is_file() || meta.len() > MAX_EPHEMERAL_SCRIPT_BYTES {
                return Err(format!(
                    "Pre-flight failed (0 Colab credits used): invalid setup_script_path '{rel}'."
                ));
            }
            Some(std::fs::read_to_string(&path).map_err(|e| {
                format!("Pre-flight failed (0 Colab credits used): failed reading '{rel}': {e}")
            })?)
        }
        (Some(_), Some(_)) => {
            return Err("Pre-flight failed (0 Colab credits used): provide either `setup_code` or `setup_script_path`, not both.".into());
        }
        _ => None,
    };

    if pip_packages.is_empty()
        && apt_packages.is_empty()
        && hf_models.is_empty()
        && setup_code.is_none()
    {
        return Err("Pre-flight failed (0 Colab credits used): specify at least one of `pip_packages`, `apt_packages`, `hf_models`, `setup_code`, or `setup_script_path`.".into());
    }

    let timeout_sec = args
        .get("timeout_sec")
        .and_then(Value::as_u64)
        .unwrap_or(1800)
        .clamp(30, 3600);

    Ok(ValidatedCacheSetupRequest {
        profile: profile.to_owned(),
        accelerator,
        high_ram,
        pip_packages,
        apt_packages,
        hf_models,
        setup_code,
        timeout_sec,
    })
}

/// Builds title-aware auto-picks matching `Google.colab` v0.9.7's multi-step
/// wizard (`Select a variant` -> `Select an accelerator` -> optional
/// `Select a machine shape` -> optional `Select a runtime version` -> `Alias your server`).
fn build_connect_auto_picks(
    accelerator: Option<&str>,
    high_ram: bool,
    alias: Option<&str>,
) -> Vec<Value> {
    let mut picks = Vec::new();
    if let Some(acc) = accelerator
        .map(normalize_accelerator)
        .filter(|s| !s.is_empty())
    {
        if acc == "CPU" || acc == "NONE" {
            picks.push(json!({
                "kind": "quickPick",
                "titleMatch": "variant",
                "match": "CPU",
                "fallbackFirst": false,
                "failOnNoMatch": true
            }));
        } else if acc.contains("TPU")
            || acc.starts_with("V2")
            || acc.starts_with("V5")
            || acc.starts_with("V6")
        {
            picks.push(json!({
                "kind": "quickPick",
                "titleMatch": "variant",
                "match": "TPU",
                "fallbackFirst": false,
                "failOnNoMatch": true
            }));
            if acc != "TPU" {
                picks.push(json!({
                    "kind": "quickPick",
                    "titleMatch": "accelerator",
                    "match": acc,
                    "fallbackFirst": false,
                    "failOnNoMatch": true
                }));
            } else {
                picks.push(json!({
                    "kind": "quickPick",
                    "titleMatch": "accelerator",
                    "match": "",
                    "fallbackFirst": true
                }));
            }
        } else {
            picks.push(json!({
                "kind": "quickPick",
                "titleMatch": "variant",
                "match": "GPU",
                "fallbackFirst": false,
                "failOnNoMatch": true
            }));
            if acc != "GPU" {
                picks.push(json!({
                    "kind": "quickPick",
                    "titleMatch": "accelerator",
                    "match": acc,
                    "fallbackFirst": false,
                    "failOnNoMatch": true
                }));
            } else {
                picks.push(json!({
                    "kind": "quickPick",
                    "titleMatch": "accelerator",
                    "match": "",
                    "fallbackFirst": true
                }));
            }
        }
    }
    // Optional step 3: machine shape (`High-RAM` vs `Standard`) when offered.
    picks.push(json!({
        "kind": "quickPick",
        "titleMatch": "machine shape",
        "match": if high_ram { "High-RAM" } else { "Standard" },
        "fallbackFirst": true
    }));
    // Optional step 4: runtime version (`Latest`) when offered.
    picks.push(json!({
        "kind": "quickPick",
        "titleMatch": "runtime version",
        "match": "Latest",
        "fallbackFirst": true
    }));
    // Final step: alias input box (Google.colab enforces <= 10 chars; empty uses default).
    picks.push(json!({
        "kind": "inputBox",
        "titleMatch": "alias",
        "value": sanitize_colab_alias(alias)
    }));
    picks
}

fn build_cache_bootstrap_py(
    drive_cache_root: &str,
    cache_profile: Option<&str>,
    mount_drive: bool,
) -> String {
    let cfg_json = serde_json::to_string(&json!({
        "drive_cache_root": drive_cache_root,
        "cache_profile": cache_profile,
        "mount_drive": mount_drive,
    }))
    .unwrap_or_else(|_| "{}".into());
    format!(
        r#"import glob, json, os, shutil, subprocess, sys, time
_t0 = time.time()
_cfg = json.loads({cfg_literal})
_root = _cfg["drive_cache_root"]
_profile = _cfg.get("cache_profile")
os.makedirs("/content/velum_out", exist_ok=True)
_drive_mounted = os.path.isdir("/content/drive/MyDrive")
if _cfg.get("mount_drive") and not _drive_mounted:
    from google.colab import drive
    drive.mount("/content/drive", force_remount=False)
    _drive_mounted = os.path.isdir("/content/drive/MyDrive")
_cache_hit = False
_env_unpacked = False
if _drive_mounted:
    _shared = os.path.join(_root, "shared")
    for _sub in ("hf_cache", "torch_cache", "pip_cache", "uv_cache", "xdg_cache"):
        os.makedirs(os.path.join(_shared, _sub), exist_ok=True)
    os.makedirs(os.path.join(_root, "envs"), exist_ok=True)
    os.environ["VELUM_CACHE_ROOT"] = _root
    os.environ["HF_HOME"] = os.path.join(_shared, "hf_cache")
    os.environ["HUGGINGFACE_HUB_CACHE"] = os.path.join(_shared, "hf_cache", "hub")
    os.environ["TORCH_HOME"] = os.path.join(_shared, "torch_cache")
    os.environ["PIP_CACHE_DIR"] = os.path.join(_shared, "pip_cache")
    os.environ["UV_CACHE_DIR"] = os.path.join(_shared, "uv_cache")
    os.environ["XDG_CACHE_HOME"] = os.path.join(_shared, "xdg_cache")
    if _profile:
        os.environ["VELUM_CACHE_PROFILE"] = _profile
        _tar = os.path.join(_root, "envs", f"{{_profile}}.tar.gz")
        _marker = "/content/velum_env/.velum_profile"
        if os.path.isfile(_tar):
            _cache_hit = True
            _cur = open(_marker).read().strip() if os.path.isfile(_marker) else ""
            if _cur != _profile:
                shutil.rmtree("/content/velum_env", ignore_errors=True)
                os.makedirs("/content/velum_env", exist_ok=True)
                _cmd = ["tar", "--use-compress-program=pigz", "-xf", _tar, "-C", "/content/velum_env"] if shutil.which("pigz") else ["tar", "-xzf", _tar, "-C", "/content/velum_env"]
                subprocess.check_call(_cmd)
                with open(_marker, "w") as _f:
                    _f.write(_profile)
                _env_unpacked = True
        if os.path.isdir("/content/velum_env"):
            for _sp in glob.glob("/content/velum_env/lib/python*/site-packages"):
                if _sp not in sys.path:
                    sys.path.insert(0, _sp)
            _bin = "/content/velum_env/bin"
            if os.path.isdir(_bin) and _bin not in os.environ.get("PATH", ""):
                os.environ["PATH"] = _bin + ":" + os.environ.get("PATH", "")
print(json.dumps({{"drive_mounted": _drive_mounted, "cache_hit": _cache_hit, "env_unpacked": _env_unpacked, "elapsed_sec": round(time.time() - _t0, 2)}}))
"#,
        cfg_literal = serde_json::to_string(&cfg_json).unwrap_or_else(|_| "\"{}\"".into())
    )
}

fn build_item_prep_py(
    batch_index: usize,
    batch_size: usize,
    drive_cache_root: &str,
    cache_profile: Option<&str>,
    pip_packages: &[String],
) -> String {
    let cfg_json = serde_json::to_string(&json!({
        "batch_index": batch_index,
        "batch_size": batch_size,
        "drive_cache_root": drive_cache_root,
        "cache_profile": cache_profile,
        "pip_packages": pip_packages,
    }))
    .unwrap_or_else(|_| "{}".into());
    format!(
        r#"import json, os, subprocess, sys
_cfg = json.loads({cfg_literal})
os.makedirs("/content/velum_out", exist_ok=True)
os.environ["VELUM_MANIFEST_PATH"] = "/content/velum_jobs_manifest.json"
os.environ["VELUM_OUTPUT_DIR"] = "/content/velum_out"
os.environ["VELUM_BATCH_INDEX"] = str(_cfg["batch_index"])
os.environ["VELUM_BATCH_SIZE"] = str(_cfg["batch_size"])
if _cfg.get("cache_profile"):
    os.environ["VELUM_CACHE_PROFILE"] = _cfg["cache_profile"]
if os.path.isdir("/content/drive/MyDrive"):
    os.environ.setdefault("VELUM_CACHE_ROOT", _cfg["drive_cache_root"])
_pkgs = _cfg.get("pip_packages") or []
if _pkgs:
    _pip = "/content/velum_env/bin/pip" if os.path.isfile("/content/velum_env/bin/pip") else None
    _cmd = [_pip, "install", "--quiet"] if _pip else [sys.executable, "-m", "pip", "install", "--quiet"]
    if os.environ.get("PIP_CACHE_DIR"):
        _cmd += ["--cache-dir", os.environ["PIP_CACHE_DIR"]]
    _cmd += _pkgs
    subprocess.check_call(_cmd)
"#,
        cfg_literal = serde_json::to_string(&cfg_json).unwrap_or_else(|_| "\"{}\"".into())
    )
}

fn build_cache_setup_py(drive_cache_root: &str, req: &ValidatedCacheSetupRequest) -> String {
    let cfg_json = serde_json::to_string(&json!({
        "drive_cache_root": drive_cache_root,
        "profile": req.profile,
        "pip_packages": req.pip_packages,
        "apt_packages": req.apt_packages,
        "hf_models": req.hf_models,
        "setup_code": req.setup_code,
    }))
    .unwrap_or_else(|_| "{}".into());
    format!(
        r#"import json, os, shutil, subprocess, sys, time
_t0 = time.time()
_cfg = json.loads({cfg_literal})
_root = _cfg["drive_cache_root"]
_profile = _cfg["profile"]
if not os.path.isdir("/content/drive/MyDrive"):
    from google.colab import drive
    drive.mount("/content/drive", force_remount=False)
_shared = os.path.join(_root, "shared")
for _sub in ("hf_cache", "torch_cache", "pip_cache", "uv_cache", "xdg_cache"):
    os.makedirs(os.path.join(_shared, _sub), exist_ok=True)
_envs_dir = os.path.join(_root, "envs")
os.makedirs(_envs_dir, exist_ok=True)
os.environ["VELUM_CACHE_ROOT"] = _root
os.environ["HF_HOME"] = os.path.join(_shared, "hf_cache")
os.environ["HUGGINGFACE_HUB_CACHE"] = os.path.join(_shared, "hf_cache", "hub")
os.environ["TORCH_HOME"] = os.path.join(_shared, "torch_cache")
os.environ["PIP_CACHE_DIR"] = os.path.join(_shared, "pip_cache")
os.environ["UV_CACHE_DIR"] = os.path.join(_shared, "uv_cache")
os.environ["XDG_CACHE_HOME"] = os.path.join(_shared, "xdg_cache")

_apt = _cfg.get("apt_packages") or []
if _apt:
    subprocess.check_call(["apt-get", "update", "-qq"])
    subprocess.check_call(["apt-get", "install", "-y", "-qq"] + _apt)

_env_dir = "/content/velum_env"
shutil.rmtree(_env_dir, ignore_errors=True)
subprocess.check_call([sys.executable, "-m", "venv", "--system-site-packages", _env_dir])
_pip = os.path.join(_env_dir, "bin", "pip")
_py = os.path.join(_env_dir, "bin", "python")

_pkgs = _cfg.get("pip_packages") or []
if _pkgs:
    subprocess.check_call([_pip, "install", "--quiet", "--cache-dir", os.environ["PIP_CACHE_DIR"]] + _pkgs)

_setup_code = _cfg.get("setup_code")
if _setup_code:
    _script = "/content/velum_cache_setup_custom.py"
    with open(_script, "w", encoding="utf-8") as _f:
        _f.write(_setup_code)
    subprocess.check_call([_py, _script])

_hf_models = _cfg.get("hf_models") or []
_cached_models = []
if _hf_models:
    try:
        import huggingface_hub
    except ImportError:
        subprocess.check_call([_pip, "install", "--quiet", "--cache-dir", os.environ["PIP_CACHE_DIR"], "huggingface_hub"])
    _dl_code = "import json, os, sys; from huggingface_hub import snapshot_download; repos = json.loads(sys.argv[1]); [print('CACHED:', r, snapshot_download(repo_id=r, cache_dir=os.environ['HUGGINGFACE_HUB_CACHE'])) for r in repos]"
    subprocess.check_call([_py, "-c", _dl_code, json.dumps(_hf_models)])
    _cached_models = list(_hf_models)

_tmp_tar = os.path.join(_envs_dir, f"{{_profile}}.tar.gz.tmp")
_final_tar = os.path.join(_envs_dir, f"{{_profile}}.tar.gz")
_pack_cmd = ["tar", "--use-compress-program=pigz", "-cf", _tmp_tar, "-C", _env_dir, "."] if shutil.which("pigz") else ["tar", "-czf", _tmp_tar, "-C", _env_dir, "."]
subprocess.check_call(_pack_cmd)
os.replace(_tmp_tar, _final_tar)
_size_mb = round(os.path.getsize(_final_tar) / (1024 * 1024), 2)
print(json.dumps({{"profile": _profile, "archive_path": _final_tar, "archive_mb": _size_mb, "hf_models_cached": _cached_models, "elapsed_sec": round(time.time() - _t0, 2)}}))
"#,
        cfg_literal = serde_json::to_string(&cfg_json).unwrap_or_else(|_| "\"{}\"".into())
    )
}

fn extract_exec_error(exec: &Value) -> String {
    if let Some(err) = exec.get("error").filter(|v| v.is_object()) {
        let ename = err.get("ename").and_then(Value::as_str).unwrap_or("Error");
        let evalue = err.get("evalue").and_then(Value::as_str).unwrap_or("");
        return format!("{ename}: {evalue}");
    }
    let stderr = exec
        .get("stderr")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if !stderr.is_empty() {
        return stderr.chars().take(400).collect();
    }
    "unknown error".into()
}

fn parse_last_json_line(stdout: &str) -> Option<Value> {
    stdout
        .lines()
        .rev()
        .map(str::trim)
        .filter(|l| l.starts_with('{') && l.ends_with('}'))
        .find_map(|l| serde_json::from_str::<Value>(l).ok())
}

fn resolve_notebook_path(workspace: &Path, rel: &str, must_exist: bool) -> Result<PathBuf, String> {
    let resolved = resolve_workspace_path(workspace, rel, must_exist)?;
    if !notebook::is_notebook_path(&resolved) {
        return Err(format!("Path '{rel}' must have a `.ipynb` extension."));
    }
    Ok(resolved)
}

/// Resolves a workspace-relative path safely, preventing `..` traversal or
/// symlink escapes outside `workspace`.
pub(crate) fn resolve_workspace_path(
    workspace: &Path,
    raw: &str,
    must_exist: bool,
) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Path cannot be empty.".into());
    }
    let root = std::fs::canonicalize(workspace)
        .map_err(|e| format!("Cannot resolve workspace root: {e}"))?;
    let candidate = Path::new(trimmed);
    let mut normalized = root.clone();
    for comp in candidate.components() {
        match comp {
            Component::Normal(seg) => normalized.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "Path '{trimmed}' must be relative to the selected workspace without '..'."
                ));
            }
        }
    }
    if must_exist {
        let canon = std::fs::canonicalize(&normalized)
            .map_err(|_| format!("Workspace file not found: '{trimmed}'."))?;
        if !canon.starts_with(&root) {
            return Err(format!("Path '{trimmed}' escapes the selected workspace."));
        }
        Ok(canon)
    } else {
        let mut cur = root.clone();
        for comp in candidate.components() {
            if let Component::Normal(seg) = comp {
                cur.push(seg);
                if let Ok(meta) = std::fs::symlink_metadata(&cur) {
                    if meta.file_type().is_symlink() {
                        return Err(format!(
                            "Refusing to write through symlink inside workspace: '{trimmed}'."
                        ));
                    }
                }
            }
        }
        let mut ancestor = normalized.as_path();
        while !ancestor.exists() {
            ancestor = ancestor
                .parent()
                .ok_or_else(|| format!("Invalid workspace path: '{trimmed}'."))?;
        }
        let canon_ancestor = std::fs::canonicalize(ancestor)
            .map_err(|e| format!("Cannot verify workspace path '{trimmed}': {e}"))?;
        if !canon_ancestor.starts_with(&root) {
            return Err(format!("Path '{trimmed}' escapes the selected workspace."));
        }
        Ok(normalized)
    }
}

fn next_cell_id(cells: &[NotebookCellData]) -> String {
    for n in 1..=10_000 {
        let cand = format!("cell-{n}");
        if !cells.iter().any(|c| c.id == cand) {
            return cand;
        }
    }
    format!("cell-{}", cells.len() + 1)
}

fn summarize_notebook_output(out: &NotebookOutput) -> Value {
    match out {
        NotebookOutput::Stream { name, text } => json!({
            "kind": "stream",
            "name": name,
            "text": text,
        }),
        NotebookOutput::ExecuteResult {
            data,
            execution_count,
        } => json!({
            "kind": "execute_result",
            "execution_count": execution_count,
            "text_plain": data.text_plain,
            "has_image": data.image_png.is_some() || data.image_svg.is_some(),
        }),
        NotebookOutput::DisplayData { data } => json!({
            "kind": "display_data",
            "text_plain": data.text_plain,
            "has_image": data.image_png.is_some() || data.image_svg.is_some(),
        }),
        NotebookOutput::Error {
            ename,
            evalue,
            traceback,
        } => json!({
            "kind": "error",
            "ename": ename,
            "evalue": evalue,
            "traceback": traceback,
        }),
    }
}

fn exec_value_to_notebook_outputs(exec: &Value) -> Vec<NotebookOutput> {
    let mut outputs = Vec::new();
    if let Some(stdout) = exec.get("stdout").and_then(Value::as_str) {
        if !stdout.is_empty() {
            outputs.push(NotebookOutput::Stream {
                name: "stdout".into(),
                text: stdout.to_owned(),
            });
        }
    }
    if let Some(stderr) = exec.get("stderr").and_then(Value::as_str) {
        if !stderr.is_empty() {
            outputs.push(NotebookOutput::Stream {
                name: "stderr".into(),
                text: stderr.to_owned(),
            });
        }
    }
    let images: Vec<String> = exec
        .get("images")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let mut img_ix = 0usize;
    if let Some(results) = exec.get("results").and_then(Value::as_array) {
        for r in results {
            let kind = r
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("display_data");
            let has_image = r.get("has_image").and_then(Value::as_bool).unwrap_or(false);
            let image_png = if has_image && img_ix < images.len() {
                let s = images[img_ix].clone();
                img_ix += 1;
                Some(s)
            } else {
                None
            };
            let bundle = MimeBundle {
                text_plain: r
                    .get("text_plain")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                text_html: r
                    .get("text_html")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                image_png,
                image_svg: None,
                extra: serde_json::Map::new(),
            };
            if kind == "execute_result" {
                outputs.push(NotebookOutput::ExecuteResult {
                    data: bundle,
                    execution_count: r.get("execution_count").and_then(Value::as_u64),
                });
            } else {
                outputs.push(NotebookOutput::DisplayData { data: bundle });
            }
        }
    }
    if let Some(err) = exec.get("error").filter(|v| v.is_object()) {
        outputs.push(NotebookOutput::Error {
            ename: err
                .get("ename")
                .and_then(Value::as_str)
                .unwrap_or("Error")
                .to_owned(),
            evalue: err
                .get("evalue")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            traceback: err
                .get("traceback")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
        });
    }
    outputs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_path_guard_blocks_traversal_and_absolute_paths() {
        let dir = std::env::temp_dir().join(format!("velum-colab-mcp-path-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/train.py"), "print(1)\n").unwrap();

        assert!(resolve_workspace_path(&dir, "sub/train.py", true).is_ok());
        assert!(resolve_workspace_path(&dir, "sub/new_out.bin", false).is_ok());
        assert!(resolve_workspace_path(&dir, "../outside.py", false).is_err());
        assert!(resolve_workspace_path(&dir, "/etc/passwd", false).is_err());
        assert!(resolve_workspace_path(&dir, "", false).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn connect_auto_picks_cover_variant_accelerator_shape_version_and_10char_alias() {
        let picks = build_connect_auto_picks(Some("a100"), true, Some("very-long-alias-name"));
        assert_eq!(picks.len(), 5);
        assert_eq!(picks[0]["titleMatch"], "variant");
        assert_eq!(picks[0]["match"], "GPU");
        assert_eq!(picks[1]["titleMatch"], "accelerator");
        assert_eq!(picks[1]["match"], "A100");
        assert_eq!(picks[1]["failOnNoMatch"], true);
        assert_eq!(picks[2]["titleMatch"], "machine shape");
        assert_eq!(picks[2]["match"], "High-RAM");
        assert_eq!(picks[3]["titleMatch"], "runtime version");
        assert_eq!(picks[3]["match"], "Latest");
        assert_eq!(picks[4]["kind"], "inputBox");
        assert_eq!(picks[4]["value"].as_str().unwrap().len(), 10);
    }

    #[test]
    fn preflight_validates_scripts_images_and_rejects_corrupt_inputs_before_boot() {
        let dir =
            std::env::temp_dir().join(format!("velum-colab-preflight-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::write(dir.join("worker.py"), "print('ok')\n").unwrap();
        // Corrupt PNG bytes must fail pre-flight with 0 credits used.
        std::fs::write(dir.join("assets/broken.png"), b"not-a-real-png").unwrap();
        // Valid 1x1 PNG must pass pre-flight.
        let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255]));
        img.save(dir.join("assets/valid.png")).unwrap();

        let bad_img = validate_ephemeral_request(
            &dir,
            &json!({
                "script_path": "worker.py",
                "accelerator": "A100",
                "upload_files": [{ "local_path": "assets/broken.png" }]
            }),
            "T4",
            5,
        );
        assert!(bad_img.is_err());
        assert!(bad_img.unwrap_err().contains("0 Colab credits used"));

        let missing_script =
            validate_ephemeral_request(&dir, &json!({ "script_path": "missing.py" }), "T4", 5);
        assert!(missing_script.is_err());

        let good = validate_ephemeral_request(
            &dir,
            &json!({
                "script_path": "worker.py",
                "accelerator": "a100",
                "high_ram": true,
                "cache_profile": "velum3d",
                "upload_files": [{ "local_path": "assets/valid.png", "remote_path": "inputs/valid.png" }],
                "download_files": [{ "remote_path": "velum_out/mesh.glb", "local_path": "out/mesh.glb" }],
                "jobs": [{ "id": "fish_1", "target_tris": 8000 }]
            }),
            "T4",
            5,
        )
        .expect("valid ephemeral request");
        assert_eq!(good.accelerator, "A100");
        assert!(good.high_ram);
        assert!(good.mount_drive);
        assert_eq!(good.cache_profile.as_deref(), Some("velum3d"));
        assert_eq!(good.upload_files.len(), 1);
        assert_eq!(good.download_files.len(), 1);
        assert_eq!(good.coalesce_secs, 5);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preflight_blocks_shell_injection_and_bad_profiles() {
        let dir = std::env::temp_dir().join(format!("velum-colab-sanitize-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        assert!(validate_cache_setup_request(
            &dir,
            &json!({ "profile": "../evil", "pip_packages": ["trimesh"] })
        )
        .is_err());
        assert!(validate_cache_setup_request(
            &dir,
            &json!({ "profile": "velum3d", "pip_packages": ["trimesh; rm -rf /"] })
        )
        .is_err());
        assert!(validate_cache_setup_request(
            &dir,
            &json!({ "profile": "velum3d", "pip_packages": ["trimesh==4.5.0"], "hf_models": ["microsoft/TRELLIS.2-4B"] })
        )
        .is_ok());

        let sanitized = ColabGuardrailsConfig {
            idle_shutdown_secs: 10,
            batch_coalesce_secs: 99,
            drive_cache_root: "/etc/evil".into(),
            default_accelerator: "l4".into(),
            ..Default::default()
        }
        .sanitized();
        assert_eq!(sanitized.idle_shutdown_secs, 60);
        assert_eq!(sanitized.batch_coalesce_secs, 30);
        assert_eq!(sanitized.drive_cache_root, DEFAULT_DRIVE_CACHE_ROOT);
        assert_eq!(sanitized.default_accelerator, "L4");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn generated_python_scripts_embed_json_cleanly_without_template_leaks() {
        let boot = build_cache_bootstrap_py(DEFAULT_DRIVE_CACHE_ROOT, Some("velum3d"), true);
        assert!(boot.contains("json.loads("));
        assert!(boot.contains("velum3d"));
        assert!(!boot.contains("{{"));
        assert!(!boot.contains("}}"));

        let prep = build_item_prep_py(
            0,
            3,
            DEFAULT_DRIVE_CACHE_ROOT,
            Some("velum3d"),
            &["trimesh".into(), "pyfqmr".into()],
        );
        assert!(prep.contains("VELUM_MANIFEST_PATH"));
        assert!(prep.contains("trimesh"));
        assert!(!prep.contains("{{"));

        let setup = build_cache_setup_py(
            DEFAULT_DRIVE_CACHE_ROOT,
            &ValidatedCacheSetupRequest {
                profile: "velum3d".into(),
                accelerator: "A100".into(),
                high_ram: true,
                pip_packages: vec!["trimesh".into(), "pyfqmr".into()],
                apt_packages: vec!["pigz".into()],
                hf_models: vec!["microsoft/TRELLIS.2-4B".into()],
                setup_code: Some("print('ready')".into()),
                timeout_sec: 1800,
            },
        );
        assert!(setup.contains("snapshot_download"));
        assert!(setup.contains("os.replace(_tmp_tar, _final_tar)"));
        assert!(!setup.contains("{{"));
        assert!(!setup.contains("}}"));
    }
}
