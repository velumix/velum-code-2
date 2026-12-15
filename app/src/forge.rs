//! Built-in Velum Forge Studio (`ViewKind::Forge`) runtime host, GitHub updater,
//! and embedded WebView2 dashboard with bidirectional IPC to Velum Code's Agent Dock.
//!
//! Resolves the `velum-forge` engine either from the repository's `velum-forge/`
//! submodule or a managed local install under `%LOCALAPPDATA%\Velum Code GPUI\velum-forge`,
//! checks and pulls updates directly from `https://github.com/velumix/velum-forge` (`main`),
//! runs the local Mission Control server silently in the background, forwards live
//! Velum Code Agent telemetry, and embeds the live Forge dashboard via `wry`.
use std::cell::RefCell;
use std::io::Read;
use std::net::TcpListener;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use flate2::read::GzDecoder;
use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
};
use serde::{Deserialize, Serialize};
use tar::Archive;
use wry::{dpi, Rect as WryRect, WebContext, WebView, WebViewBuilder};

use crate::palette as c;

pub const FORGE_REPO_SLUG: &str = "velumix/velum-forge";
pub const FORGE_REPO_URL: &str = "https://github.com/velumix/velum-forge.git";
const FORGE_COMMIT_API_URL: &str = "https://api.github.com/repos/velumix/velum-forge/commits/main";
const FORGE_TARBALL_URL: &str = "https://api.github.com/repos/velumix/velum-forge/tarball/main";
const COMMIT_MARKER_FILE: &str = ".velum-forge-commit";
const AUTO_UPDATE_INTERVAL_SECS: u64 = 120;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ForgeStatus {
    Stopped,
    Starting,
    Running { url: String, port: u16 },
    Updating { message: String },
    SetupNeeded { reason: String },
    Error { message: String },
}

#[derive(Clone, Debug, Default)]
pub struct ForgeGitInfo {
    pub local_sha: String,
    pub local_short: String,
    pub remote_sha: String,
    pub remote_short: String,
    pub remote_subject: String,
    pub update_available: bool,
    pub deferred_reason: Option<String>,
    pub checked_remote: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct AgentTelemetryPayload {
    pub active: bool,
    pub source: String,
    pub thread_title: String,
    pub bot: String,
    pub phase: String,
    pub active_tool: String,
    pub detail: String,
    pub workspace: String,
}

#[derive(Clone, Debug)]
pub enum ForgeEvent {
    SendToAgent {
        title: String,
        prompt: String,
        asset_dir: String,
    },
    OpenExternalUrl(String),
    OpenForgeFolder(PathBuf),
    Open3dViewport {
        path: PathBuf,
        title: String,
    },
    SendToRoblox {
        asset_name: String,
        title: String,
        model_path: PathBuf,
        staged_dir: PathBuf,
        textures: Vec<PathBuf>,
        dimensions_studs: Option<[f64; 3]>,
    },
    ToggleAgentDock,
    ForgeUpdated,
    Notify {
        text: String,
        error: bool,
    },
}

impl EventEmitter<ForgeEvent> for ForgePane {}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ForgeIpcCommand {
    SendToAgent {
        #[serde(default)]
        title: String,
        #[serde(default)]
        prompt: String,
        #[serde(default)]
        asset_dir: String,
    },
    PullForgeUpdate,
    ForgeServerReloadNeeded {
        #[serde(default)]
        local_short: String,
        #[serde(default)]
        local_subject: String,
    },
    OpenPath {
        #[serde(default)]
        path: String,
    },
    Open3dViewport {
        #[serde(default)]
        path: String,
        #[serde(default)]
        title: String,
    },
    SendToRoblox {
        #[serde(default)]
        asset_name: String,
        #[serde(default)]
        title: String,
        #[serde(default)]
        model_path: String,
        #[serde(default)]
        staged_dir: String,
        #[serde(default)]
        textures: Vec<String>,
        #[serde(default)]
        dimensions_studs: Option<[f64; 3]>,
    },
}

struct ForgeServerProcess {
    child: Child,
}

impl Drop for ForgeServerProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct WebViewHost {
    _context: WebContext,
    webview: WebView,
    loaded_url: String,
    last_bounds: Option<(i32, i32, i32, i32)>,
    visible: bool,
}

pub struct ForgePane {
    workspace_dir: PathBuf,
    forge_dir: Option<PathBuf>,
    status: ForgeStatus,
    git_info: ForgeGitInfo,
    git_busy: bool,
    auto_update: bool,
    setup_busy: bool,
    auto_venv_attempted: bool,
    agent_live_label: Option<String>,
    server: Arc<Mutex<Option<ForgeServerProcess>>>,
    remote_etag: Arc<Mutex<Option<String>>>,
    webview: Rc<RefCell<Option<WebViewHost>>>,
    webview_error: Rc<RefCell<Option<String>>>,
    obscured: bool,
    ipc_tx: mpsc::Sender<String>,
    _ipc_pump: Task<()>,
    _auto_update_pump: Task<()>,
    last_telemetry_sent: Instant,
}

impl ForgePane {
    pub fn new(workspace_dir: PathBuf, cx: &mut Context<Self>) -> Self {
        let forge_dir = resolve_forge_root(&workspace_dir);
        let (ipc_tx, ipc_rx) = mpsc::channel::<String>();
        let ipc_pump = cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(120))
                .await;
            let mut drained = Vec::new();
            while let Ok(msg) = ipc_rx.try_recv() {
                drained.push(msg);
            }
            if drained.is_empty() {
                continue;
            }
            let updated = this.update(cx, |this, cx| {
                for raw in drained {
                    this.handle_ipc_message(&raw, cx);
                }
            });
            if updated.is_err() {
                break;
            }
        });

        let auto_update_pump = cx.spawn(async move |this, cx| {
            // Auto-update shortly after app startup so Forge is live and current immediately.
            cx.background_executor().timer(Duration::from_secs(2)).await;
            if this
                .update(cx, |this, cx| this.run_auto_update_cycle(true, cx))
                .is_err()
            {
                return;
            }
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(AUTO_UPDATE_INTERVAL_SECS))
                    .await;
                if this
                    .update(cx, |this, cx| this.run_auto_update_cycle(false, cx))
                    .is_err()
                {
                    break;
                }
            }
        });

        let mut git_info = ForgeGitInfo::default();
        if let Some(dir) = &forge_dir {
            git_info = read_local_git_info(dir);
        }

        Self {
            workspace_dir,
            forge_dir,
            status: ForgeStatus::Stopped,
            git_info,
            git_busy: false,
            auto_update: true,
            setup_busy: false,
            auto_venv_attempted: false,
            agent_live_label: None,
            server: Arc::new(Mutex::new(None)),
            remote_etag: Arc::new(Mutex::new(None)),
            webview: Rc::new(RefCell::new(None)),
            webview_error: Rc::new(RefCell::new(None)),
            obscured: true,
            ipc_tx,
            _ipc_pump: ipc_pump,
            _auto_update_pump: auto_update_pump,
            last_telemetry_sent: Instant::now()
                .checked_sub(Duration::from_secs(10))
                .unwrap_or_else(Instant::now),
        }
    }

    pub fn set_obscured(&mut self, obscured: bool, _cx: &mut Context<Self>) {
        if self.obscured == obscured {
            return;
        }
        self.obscured = obscured;
        let show = !obscured && matches!(self.status, ForgeStatus::Running { .. });
        self.sync_webview_visibility(show);
    }

    fn sync_webview_visibility(&self, visible: bool) {
        if let Some(host) = self.webview.borrow_mut().as_mut() {
            if host.visible != visible {
                let _ = host.webview.set_visible(visible);
                host.visible = visible;
            }
        }
    }

    pub fn is_running(&self) -> bool {
        matches!(self.status, ForgeStatus::Running { .. })
    }

    pub fn update_available(&self) -> bool {
        self.git_info.update_available
    }

    pub fn active_url(&self) -> Option<String> {
        match &self.status {
            ForgeStatus::Running { url, .. } => Some(url.clone()),
            _ => None,
        }
    }

    pub fn set_agent_live_label(&mut self, label: Option<String>, cx: &mut Context<Self>) {
        if self.agent_live_label != label {
            self.agent_live_label = label;
            cx.notify();
        }
    }

    pub fn set_workspace_dir(&mut self, workspace_dir: PathBuf, cx: &mut Context<Self>) {
        if self.workspace_dir == workspace_dir {
            return;
        }
        self.workspace_dir = workspace_dir.clone();
        let resolved = resolve_forge_root(&workspace_dir);
        let dir_changed = resolved != self.forge_dir;
        if dir_changed {
            self.forge_dir = resolved;
            if let Some(dir) = &self.forge_dir {
                self.git_info = read_local_git_info(dir);
            }
            if let Ok(mut guard) = self.remote_etag.lock() {
                *guard = None;
            }
        }
        if let Some(url) = self.active_url() {
            let ws_str = workspace_dir.to_string_lossy().into_owned();
            std::thread::spawn(move || {
                let _ = post_json_fire_and_forget(
                    &format!("{url}/api/workspace"),
                    &serde_json::json!({ "workspace_dir": ws_str }),
                );
            });
        }
        if dir_changed && self.auto_update && !self.git_busy && !self.setup_busy {
            self.run_auto_update_cycle(false, cx);
        }
        cx.notify();
    }

    pub fn push_agent_telemetry(&mut self, payload: AgentTelemetryPayload, force: bool) {
        let Some(url) = self.active_url() else {
            return;
        };
        if !force && self.last_telemetry_sent.elapsed() < Duration::from_millis(650) {
            return;
        }
        self.last_telemetry_sent = Instant::now();
        std::thread::spawn(move || {
            let _ = post_json_fire_and_forget(&format!("{url}/api/agent-telemetry"), &payload);
        });
    }

    /// Ensures the Forge Studio server is started when the user opens `ViewKind::Forge`.
    pub fn ensure_started(&mut self, cx: &mut Context<Self>) {
        if matches!(
            self.status,
            ForgeStatus::Running { .. } | ForgeStatus::Starting | ForgeStatus::Updating { .. }
        ) {
            if !self.git_info.checked_remote && !self.git_busy {
                self.check_github_updates(false, cx);
            }
            return;
        }
        self.start_server(cx);
        if !self.git_info.checked_remote && !self.git_busy {
            self.check_github_updates(false, cx);
        }
    }

    pub fn start_server(&mut self, cx: &mut Context<Self>) {
        self.forge_dir = resolve_forge_root(&self.workspace_dir);
        let Some(forge_dir) = self.forge_dir.clone() else {
            self.status = ForgeStatus::SetupNeeded {
                reason: "Velum Forge is not installed locally yet. Click 'Install from GitHub' to pull velumix/velum-forge right into Velum Code 2.".into(),
            };
            self.sync_webview_visibility(false);
            cx.notify();
            return;
        };

        self.stop_server_inner();
        self.status = ForgeStatus::Starting;
        self.sync_webview_visibility(false);
        cx.notify();

        let ws_dir = self.workspace_dir.clone();
        let server_slot = self.server.clone();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(spawn_forge_server(&forge_dir, &ws_dir, server_slot));
        });

        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok((port, url)) => {
                        this.status = ForgeStatus::Running {
                            url: url.clone(),
                            port,
                        };
                        if let Some(host) = this.webview.borrow_mut().as_mut() {
                            let _ = host.webview.load_url(&url);
                            host.loaded_url = url;
                        }
                    }
                    Err(LaunchError::NeedsVenv(reason)) => {
                        if !this.auto_venv_attempted {
                            this.auto_venv_attempted = true;
                            this.auto_provision_lightweight_venv(reason, cx);
                        } else {
                            this.status = ForgeStatus::SetupNeeded { reason };
                            this.sync_webview_visibility(false);
                        }
                    }
                    Err(LaunchError::Failed(message)) => {
                        this.status = ForgeStatus::Error { message };
                        this.sync_webview_visibility(false);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn auto_provision_lightweight_venv(&mut self, fallback_reason: String, cx: &mut Context<Self>) {
        let Some(forge_dir) = self.forge_dir.clone() else {
            self.status = ForgeStatus::SetupNeeded {
                reason: fallback_reason,
            };
            self.sync_webview_visibility(false);
            cx.notify();
            return;
        };
        self.setup_busy = true;
        self.status = ForgeStatus::Updating {
            message: "Auto-provisioning Velum Forge Python .venv (pillow, numpy)…".into(),
        };
        self.sync_webview_visibility(false);
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(ensure_forge_venv_lightweight(&forge_dir));
        });

        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.setup_busy = false;
                match result {
                    Ok(()) => {
                        cx.emit(ForgeEvent::Notify {
                            text: "Velum Forge Python .venv provisioned automatically.".into(),
                            error: false,
                        });
                        this.start_server(cx);
                    }
                    Err(err) => {
                        this.status = ForgeStatus::SetupNeeded {
                            reason: format!("{fallback_reason}\n\nAuto-provision detail: {err}"),
                        };
                        this.sync_webview_visibility(false);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn restart_server(&mut self, cx: &mut Context<Self>) {
        self.stop_server_inner();
        self.start_server(cx);
    }

    fn stop_server_inner(&self) {
        if let Ok(mut guard) = self.server.lock() {
            *guard = None;
        }
    }

    pub fn reload_webview(&self) {
        if let Some(host) = self.webview.borrow().as_ref() {
            let _ = host.webview.evaluate_script("window.location.reload();");
        }
    }

    pub fn toggle_auto_update(&mut self, cx: &mut Context<Self>) {
        self.auto_update = !self.auto_update;
        let enabled = self.auto_update;
        cx.emit(ForgeEvent::Notify {
            text: if enabled {
                "Velum Forge live auto-update enabled (syncs on startup and when updates go live)."
                    .into()
            } else {
                "Velum Forge live auto-update paused (use 'Pull GitHub' to update manually).".into()
            },
            error: false,
        });
        if enabled {
            self.run_auto_update_cycle(false, cx);
        }
        cx.notify();
    }

    /// Checks `velumix/velum-forge` `main` (ETag-cached) and automatically pulls & populates
    /// live updates on startup and during background polling when safe.
    pub fn run_auto_update_cycle(&mut self, is_startup: bool, cx: &mut Context<Self>) {
        if !self.auto_update || self.git_busy || self.setup_busy {
            return;
        }
        self.git_busy = true;
        cx.notify();

        let target_dir = self
            .forge_dir
            .clone()
            .or_else(|| resolve_forge_root(&self.workspace_dir))
            .unwrap_or_else(managed_forge_dir);
        let active_url = self.active_url();
        let etag_slot = self.remote_etag.clone();
        let prev_info = self.git_info.clone();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(check_and_auto_sync(
                &target_dir,
                active_url.as_deref(),
                &etag_slot,
                &prev_info,
                is_startup,
            ));
        });

        cx.spawn(async move |this, cx| {
            let Ok(outcome) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.git_busy = false;
                match outcome {
                    AutoSyncOutcome::UpToDate(info) => {
                        this.git_info = info;
                    }
                    AutoSyncOutcome::Deferred { info, reason } => {
                        let mut updated_info = info;
                        updated_info.deferred_reason = Some(reason);
                        this.git_info = updated_info;
                    }
                    AutoSyncOutcome::Updated { dir, info, summary } => {
                        let was_running = this.is_running();
                        let was_setup_needed =
                            matches!(this.status, ForgeStatus::SetupNeeded { .. });
                        this.forge_dir = Some(dir);
                        this.git_info = info;
                        cx.emit(ForgeEvent::Notify {
                            text: summary,
                            error: false,
                        });
                        cx.emit(ForgeEvent::ForgeUpdated);
                        if was_running {
                            this.restart_server(cx);
                        } else if was_setup_needed {
                            this.start_server(cx);
                        }
                    }
                    AutoSyncOutcome::Failed(err) => {
                        this.git_info.error = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn check_github_updates(&mut self, notify_user: bool, cx: &mut Context<Self>) {
        if self.git_busy {
            return;
        }
        self.git_busy = true;
        cx.notify();

        let forge_dir = self
            .forge_dir
            .clone()
            .or_else(|| resolve_forge_root(&self.workspace_dir));
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(check_remote_git_info(forge_dir.as_deref()));
        });

        cx.spawn(async move |this, cx| {
            let Ok(info) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.git_busy = false;
                let upd = info.update_available;
                let remote_short = info.remote_short.clone();
                let err = info.error.clone();
                this.git_info = info;
                if notify_user {
                    if let Some(e) = err {
                        cx.emit(ForgeEvent::Notify {
                            text: format!("Velum Forge GitHub check failed: {e}"),
                            error: true,
                        });
                    } else if upd {
                        let subj = if this.git_info.remote_subject.is_empty() {
                            String::new()
                        } else {
                            format!(" — {}", this.git_info.remote_subject)
                        };
                        cx.emit(ForgeEvent::Notify {
                            text: format!(
                                "Velum Forge update available on GitHub (@{remote_short}{subj}). Click 'Pull Update' to install."
                            ),
                            error: false,
                        });
                    } else {
                        cx.emit(ForgeEvent::Notify {
                            text: "Velum Forge is up to date with GitHub (velumix/velum-forge)."
                                .into(),
                            error: false,
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn pull_github_update(&mut self, cx: &mut Context<Self>) {
        if self.git_busy {
            return;
        }
        self.git_busy = true;
        self.stop_server_inner();
        self.sync_webview_visibility(false);
        self.status = ForgeStatus::Updating {
            message: "Pulling latest Velum Forge from github.com/velumix/velum-forge (main)…"
                .into(),
        };
        cx.notify();

        let target_dir = self
            .forge_dir
            .clone()
            .or_else(|| resolve_forge_root(&self.workspace_dir))
            .unwrap_or_else(managed_forge_dir);
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(sync_forge_from_github(&target_dir));
        });

        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.git_busy = false;
                match result {
                    Ok((dir, info, msg)) => {
                        this.forge_dir = Some(dir);
                        this.git_info = info;
                        cx.emit(ForgeEvent::Notify {
                            text: msg,
                            error: false,
                        });
                        cx.emit(ForgeEvent::ForgeUpdated);
                        this.start_server(cx);
                    }
                    Err(err) => {
                        this.status = ForgeStatus::Error {
                            message: format!("Could not update Velum Forge from GitHub: {err}"),
                        };
                        cx.emit(ForgeEvent::Notify {
                            text: format!("Velum Forge update failed: {err}"),
                            error: true,
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn run_venv_setup(&mut self, cx: &mut Context<Self>) {
        if self.setup_busy {
            return;
        }
        let Some(forge_dir) = self
            .forge_dir
            .clone()
            .or_else(|| resolve_forge_root(&self.workspace_dir))
        else {
            self.pull_github_update(cx);
            return;
        };
        self.setup_busy = true;
        self.stop_server_inner();
        self.sync_webview_visibility(false);
        self.status = ForgeStatus::Updating {
            message: "Provisioning Velum Forge Python 3.12 .venv (install.ps1)… This may take 1–2 minutes on first run."
                .into(),
        };
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(run_forge_installer_script(&forge_dir));
        });

        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.setup_busy = false;
                match result {
                    Ok(()) => {
                        cx.emit(ForgeEvent::Notify {
                            text: "Velum Forge .venv provisioned! Starting Mission Control Studio…"
                                .into(),
                            error: false,
                        });
                        this.start_server(cx);
                    }
                    Err(err) => {
                        this.status = ForgeStatus::Error {
                            message: format!("Velum Forge setup failed: {err}"),
                        };
                        cx.emit(ForgeEvent::Notify {
                            text: format!("Velum Forge setup failed: {err}"),
                            error: true,
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn handle_ipc_message(&mut self, raw: &str, cx: &mut Context<Self>) {
        let Ok(cmd) = parse_ipc_command(raw) else {
            return;
        };
        match cmd {
            ForgeIpcCommand::SendToAgent {
                title,
                prompt,
                asset_dir,
            } => {
                cx.emit(ForgeEvent::SendToAgent {
                    title,
                    prompt,
                    asset_dir,
                });
            }
            ForgeIpcCommand::PullForgeUpdate => {
                self.pull_github_update(cx);
            }
            ForgeIpcCommand::ForgeServerReloadNeeded {
                local_short,
                local_subject,
            } => {
                let subj = if local_subject.is_empty() {
                    String::new()
                } else {
                    format!(" — {local_subject}")
                };
                cx.emit(ForgeEvent::Notify {
                    text: format!(
                        "Velum Forge updated to @{local_short}{subj}. Reloading live engine…"
                    ),
                    error: false,
                });
                self.restart_server(cx);
            }
            ForgeIpcCommand::OpenPath { path } => {
                let p = PathBuf::from(path);
                if p.exists() {
                    cx.emit(ForgeEvent::OpenForgeFolder(p));
                }
            }
            ForgeIpcCommand::Open3dViewport { path, title } => {
                let p = PathBuf::from(path);
                if p.is_file() {
                    cx.emit(ForgeEvent::Open3dViewport { path: p, title });
                } else {
                    cx.emit(ForgeEvent::Notify {
                        text: "Exported 3D mesh file was not found on disk.".into(),
                        error: true,
                    });
                }
            }
            ForgeIpcCommand::SendToRoblox {
                asset_name,
                title,
                model_path,
                staged_dir,
                textures,
                dimensions_studs,
            } => {
                cx.emit(ForgeEvent::SendToRoblox {
                    asset_name,
                    title,
                    model_path: PathBuf::from(model_path),
                    staged_dir: PathBuf::from(staged_dir),
                    textures: textures.into_iter().map(PathBuf::from).collect(),
                    dimensions_studs,
                });
            }
        }
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (status_label, status_color) = match &self.status {
            ForgeStatus::Running { port, .. } => (format!("Live · 127.0.0.1:{port}"), c::green()),
            ForgeStatus::Starting => ("Starting Engine…".into(), c::accent()),
            ForgeStatus::Updating { .. } => ("Syncing…".into(), c::yellow()),
            ForgeStatus::SetupNeeded { .. } => ("Setup Needed".into(), c::yellow()),
            ForgeStatus::Error { .. } => ("Error".into(), c::red()),
            ForgeStatus::Stopped => ("Stopped".into(), c::text_muted()),
        };

        let git_label = if self.git_busy {
            "Syncing GitHub…".to_owned()
        } else if self.git_info.update_available {
            if self.git_info.deferred_reason.is_some() {
                format!("Update @{} (paused)", self.git_info.remote_short)
            } else {
                format!(
                    "Update @{} → @{}",
                    if self.git_info.local_short.is_empty() {
                        "local"
                    } else {
                        &self.git_info.local_short
                    },
                    self.git_info.remote_short
                )
            }
        } else if !self.git_info.local_short.is_empty() {
            format!("velum-forge @{}", self.git_info.local_short)
        } else {
            FORGE_REPO_SLUG.to_owned()
        };
        let git_color = if self.git_info.update_available {
            c::yellow()
        } else if !self.git_info.local_short.is_empty() {
            c::green()
        } else {
            c::text_muted()
        };

        let external_url = self.active_url();
        let forge_folder = self.forge_dir.clone();

        h_flex()
            .h(px(38.))
            .flex_none()
            .px_3()
            .gap_2()
            .bg(c::surface())
            .border_b_1()
            .border_color(c::border())
            .text_xs()
            .child(
                Icon::new(IconName::Inspector)
                    .xsmall()
                    .text_color(c::accent()),
            )
            .child(
                div()
                    .font_semibold()
                    .text_color(c::text())
                    .child("Velum Forge"),
            )
            .child(
                h_flex()
                    .gap_1()
                    .px_2()
                    .py_0p5()
                    .rounded_md()
                    .bg(c::element())
                    .child(div().size(px(6.)).rounded_full().bg(status_color))
                    .child(div().text_color(status_color).child(status_label)),
            )
            .when_some(self.agent_live_label.clone(), |d, lbl| {
                d.child(
                    h_flex()
                        .gap_1()
                        .px_2()
                        .py_0p5()
                        .rounded_md()
                        .bg(c::element_selected())
                        .child(Icon::new(IconName::Bot).xsmall().text_color(c::accent()))
                        .child(
                            div()
                                .max_w(px(240.))
                                .truncate()
                                .text_color(c::text())
                                .child(lbl),
                        ),
                )
            })
            .child(div().flex_1())
            .child(
                h_flex()
                    .gap_1()
                    .px_2()
                    .py_0p5()
                    .rounded_md()
                    .bg(c::element())
                    .child(Icon::new(IconName::Github).xsmall().text_color(git_color))
                    .child(div().text_color(git_color).child(git_label)),
            )
            .child(
                Button::new("forge-auto-update-toggle")
                    .ghost()
                    .xsmall()
                    .label(if self.auto_update {
                        "Auto-Sync: ON"
                    } else {
                        "Auto-Sync: OFF"
                    })
                    .tooltip(
                        "Auto-update Velum Forge on startup and whenever new commits go live on GitHub",
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_auto_update(cx);
                    })),
            )
            .child(
                Button::new("forge-check-git")
                    .ghost()
                    .xsmall()
                    .icon(IconName::RefreshCw)
                    .tooltip("Check velumix/velum-forge on GitHub for updates")
                    .disabled(self.git_busy || self.setup_busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.check_github_updates(true, cx);
                    })),
            )
            .child(
                Button::new("forge-pull-git")
                    .xsmall()
                    .when(self.git_info.update_available, |b| b.primary())
                    .when(!self.git_info.update_available, |b| b.ghost())
                    .icon(IconName::ArrowDown)
                    .label(if self.git_info.update_available {
                        "Pull Update"
                    } else {
                        "Pull GitHub"
                    })
                    .tooltip(
                        "Pull latest Velum Forge code from github.com/velumix/velum-forge and reload",
                    )
                    .disabled(self.git_busy || self.setup_busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.pull_github_update(cx);
                    })),
            )
            .child(
                Button::new("forge-toggle-agent")
                    .ghost()
                    .xsmall()
                    .icon(IconName::PanelRight)
                    .label("Agent Dock")
                    .tooltip("Toggle side-by-side AI Agent Dock")
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(ForgeEvent::ToggleAgentDock);
                    })),
            )
            .when(self.is_running(), |d| {
                d.child(
                    Button::new("forge-reload-ui")
                        .ghost()
                        .xsmall()
                        .label("Reload")
                        .tooltip("Reload embedded Velum Forge dashboard")
                        .on_click(cx.listener(|this, _, _, _| {
                            this.reload_webview();
                        })),
                )
            })
            .child(
                Button::new("forge-restart")
                    .ghost()
                    .xsmall()
                    .label("Restart")
                    .tooltip("Restart embedded Velum Forge Studio engine")
                    .disabled(self.git_busy || self.setup_busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.restart_server(cx);
                    })),
            )
            .when_some(forge_folder, |d, folder| {
                d.child(
                    Button::new("forge-open-dir")
                        .ghost()
                        .xsmall()
                        .icon(IconName::FolderOpen)
                        .tooltip("Reveal Velum Forge folder")
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(ForgeEvent::OpenForgeFolder(folder.clone()));
                        })),
                )
            })
            .when_some(external_url, |d, url| {
                d.child(
                    Button::new("forge-open-ext")
                        .ghost()
                        .xsmall()
                        .icon(IconName::ExternalLink)
                        .tooltip("Open Velum Forge Studio in external browser")
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(ForgeEvent::OpenExternalUrl(url.clone()));
                        })),
                )
            })
    }

    fn render_status_body(
        &self,
        title: String,
        detail: String,
        show_install: bool,
        show_venv: bool,
        show_retry: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        v_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .items_center()
            .justify_center()
            .p_6()
            .gap_3()
            .bg(c::bg())
            .child(
                Icon::new(IconName::Inspector)
                    .large()
                    .text_color(c::accent()),
            )
            .child(
                div()
                    .text_base()
                    .font_semibold()
                    .text_color(c::text())
                    .child(title),
            )
            .child(
                div()
                    .max_w(px(560.))
                    .text_sm()
                    .text_color(c::text_muted())
                    .child(detail),
            )
            .child(
                h_flex()
                    .gap_2()
                    .pt_2()
                    .when(show_install, |d| {
                        d.child(
                            Button::new("forge-body-pull")
                                .primary()
                                .small()
                                .icon(IconName::ArrowDown)
                                .label("Install / Pull from GitHub")
                                .disabled(self.git_busy || self.setup_busy)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.pull_github_update(cx);
                                })),
                        )
                    })
                    .when(show_venv, |d| {
                        d.child(
                            Button::new("forge-body-venv")
                                .primary()
                                .small()
                                .icon(IconName::Settings2)
                                .label("Provision Python .venv (install.ps1)")
                                .disabled(self.git_busy || self.setup_busy)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.run_venv_setup(cx);
                                })),
                        )
                    })
                    .when(show_retry, |d| {
                        d.child(
                            Button::new("forge-body-retry")
                                .small()
                                .icon(IconName::RefreshCw)
                                .label("Retry Start")
                                .disabled(self.git_busy || self.setup_busy)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.start_server(cx);
                                })),
                        )
                    }),
            )
            .into_any_element()
    }
}

impl Render for ForgePane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body: AnyElement = match &self.status {
            ForgeStatus::Running { url, .. } => {
                let webview_slot = self.webview.clone();
                let error_slot = self.webview_error.clone();
                let url = url.clone();
                let obscured = self.obscured;
                let ipc_tx = self.ipc_tx.clone();
                let err_msg = error_slot.borrow().clone();

                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .bg(c::editor_dark())
                    .when_some(err_msg, |d, msg| {
                        d.child(
                            v_flex()
                                .size_full()
                                .items_center()
                                .justify_center()
                                .p_6()
                                .gap_2()
                                .child(
                                    Icon::new(IconName::TriangleAlert)
                                        .large()
                                        .text_color(c::yellow()),
                                )
                                .child(div().text_xs().text_color(c::text_muted()).child(msg)),
                        )
                    })
                    .child(
                        canvas(
                            |_, _, _| {},
                            move |bounds, _, window, _| {
                                sync_forge_webview(
                                    &webview_slot,
                                    &error_slot,
                                    &url,
                                    bounds,
                                    obscured,
                                    &ipc_tx,
                                    window,
                                );
                            },
                        )
                        .size_full(),
                    )
                    .into_any_element()
            }
            ForgeStatus::Starting => self.render_status_body(
                "Starting Velum Forge Mission Control…".into(),
                "Booting the local Velum Forge Studio server and live AI file watcher.".into(),
                false,
                false,
                false,
                cx,
            ),
            ForgeStatus::Updating { message } => self.render_status_body(
                "Updating Velum Forge…".into(),
                message.clone(),
                false,
                false,
                false,
                cx,
            ),
            ForgeStatus::SetupNeeded { reason } => {
                let has_dir = self.forge_dir.is_some();
                self.render_status_body(
                    "Velum Forge Setup Required".into(),
                    reason.clone(),
                    !has_dir,
                    has_dir,
                    has_dir,
                    cx,
                )
            }
            ForgeStatus::Error { message } => self.render_status_body(
                "Velum Forge Engine Could Not Start".into(),
                message.clone(),
                true,
                self.forge_dir.is_some(),
                true,
                cx,
            ),
            ForgeStatus::Stopped => self.render_status_body(
                "Velum Forge Studio".into(),
                "Live AI-driven 3D CAD, Cycles PBR baking, Stage 0 Depth/Normal analysis, and iterative critic dashboard synced from velumix/velum-forge.".into(),
                self.forge_dir.is_none(),
                false,
                true,
                cx,
            ),
        };

        v_flex()
            .size_full()
            .bg(c::bg())
            .child(self.render_header(cx))
            .child(body)
    }
}

fn sync_forge_webview(
    slot: &Rc<RefCell<Option<WebViewHost>>>,
    err_slot: &Rc<RefCell<Option<String>>>,
    url: &str,
    bounds: Bounds<Pixels>,
    obscured: bool,
    ipc_tx: &mpsc::Sender<String>,
    window: &mut Window,
) {
    let x = f32::from(bounds.origin.x);
    let y = f32::from(bounds.origin.y);
    let w = f32::from(bounds.size.width).max(0.);
    let h = f32::from(bounds.size.height).max(0.);
    let rect_key = (
        x.round() as i32,
        y.round() as i32,
        w.round() as i32,
        h.round() as i32,
    );
    let wry_rect = WryRect {
        position: dpi::LogicalPosition::new(x as f64, y as f64).into(),
        size: dpi::LogicalSize::new(w.max(1.) as f64, h.max(1.) as f64).into(),
    };
    let should_show = !obscured && w >= 16. && h >= 16.;

    let mut guard = slot.borrow_mut();
    if guard.is_none() {
        if !should_show || err_slot.borrow().is_some() {
            return;
        }
        let data_dir = forge_webview_data_dir();
        let _ = std::fs::create_dir_all(&data_dir);
        let mut context = WebContext::new(Some(data_dir));
        let tx = ipc_tx.clone();
        let built = WebViewBuilder::new_with_web_context(&mut context)
            .with_url(url)
            .with_bounds(wry_rect)
            .with_devtools(cfg!(any(debug_assertions, feature = "devtools")))
            .with_visible(true)
            .with_ipc_handler(move |req| {
                let _ = tx.send(req.body().clone());
            })
            .build_as_child(window);
        match built {
            Ok(webview) => {
                *guard = Some(WebViewHost {
                    _context: context,
                    webview,
                    loaded_url: url.to_owned(),
                    last_bounds: Some(rect_key),
                    visible: true,
                });
            }
            Err(err) => {
                *err_slot.borrow_mut() = Some(format!(
                    "Embedded WebView2 could not start ({err}). Use the External Browser button in the header."
                ));
            }
        }
        return;
    }

    if let Some(host) = guard.as_mut() {
        if host.loaded_url != url {
            let _ = host.webview.load_url(url);
            host.loaded_url = url.to_owned();
        }
        if host.last_bounds != Some(rect_key) && w >= 16. && h >= 16. {
            let _ = host.webview.set_bounds(wry_rect);
            host.last_bounds = Some(rect_key);
        }
        if host.visible != should_show {
            let _ = host.webview.set_visible(should_show);
            host.visible = should_show;
        }
    }
}

fn forge_webview_data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("Velum Code GPUI")
        .join("webview2-forge")
}

pub fn managed_forge_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("Velum Code GPUI")
        .join("velum-forge")
}

fn is_valid_forge_dir(dir: &Path) -> bool {
    dir.join("velum_forge").join("studio_server.py").is_file()
}

/// Locates the `velum-forge` installation: explicit env var (`VELUM_FORGE_DIR` / `VELUM_FORGE_HOME`),
/// workspace submodule, alongside the executable, then the managed `%LOCALAPPDATA%\Velum Code GPUI\velum-forge` copy.
pub fn resolve_forge_root(workspace_dir: &Path) -> Option<PathBuf> {
    for env_key in ["VELUM_FORGE_DIR", "VELUM_FORGE_HOME"] {
        if let Some(env_dir) = std::env::var_os(env_key) {
            let p = PathBuf::from(env_dir);
            if is_valid_forge_dir(&p) {
                return Some(p);
            }
        }
    }

    let ws_sub = workspace_dir.join("velum-forge");
    if is_valid_forge_dir(&ws_sub) {
        return Some(ws_sub);
    }
    if is_valid_forge_dir(workspace_dir) {
        return Some(workspace_dir.to_path_buf());
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            let beside = parent.join("velum-forge");
            if is_valid_forge_dir(&beside) {
                return Some(beside);
            }
        }
    }

    let managed = managed_forge_dir();
    if is_valid_forge_dir(&managed) {
        return Some(managed);
    }

    None
}

enum LaunchError {
    NeedsVenv(String),
    Failed(String),
}

fn read_configured_forge_python() -> Option<PathBuf> {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)?;
    let cfg_path = home.join(".velum-forge").join("config.json");
    let raw = std::fs::read_to_string(cfg_path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let py = val["python_exe"].as_str().map(PathBuf::from)?;
    if py.is_file() {
        Some(py)
    } else {
        None
    }
}

fn find_forge_python(forge_dir: &Path) -> Option<(PathBuf, bool)> {
    #[cfg(windows)]
    let venv_py = forge_dir.join(".venv").join("Scripts").join("python.exe");
    #[cfg(not(windows))]
    let venv_py = forge_dir.join(".venv").join("bin").join("python");

    if venv_py.is_file() {
        return Some((venv_py, true));
    }

    if let Some(cfg_py) = read_configured_forge_python() {
        return Some((cfg_py, true));
    }

    for cand in ["python", "python3"] {
        if let Ok(status) = hidden_cmd(cand)
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
        {
            if status.success() {
                return Some((PathBuf::from(cand), false));
            }
        }
    }
    None
}

fn spawn_forge_server(
    forge_dir: &Path,
    workspace_dir: &Path,
    server_slot: Arc<Mutex<Option<ForgeServerProcess>>>,
) -> Result<(u16, String), LaunchError> {
    let Some((python_exe, is_venv)) = find_forge_python(forge_dir) else {
        return Err(LaunchError::NeedsVenv(
            "Python 3.12 / Velum Forge .venv was not detected. Click 'Provision Python .venv (install.ps1)' to install it automatically.".into(),
        ));
    };

    let port = TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .unwrap_or(8765);

    let mut cmd = hidden_cmd(&python_exe);
    cmd.args(["-m", "velum_forge.cli", "studio", "--port"])
        .arg(port.to_string())
        .arg("--no-open")
        .current_dir(forge_dir)
        .env("PYTHONPATH", forge_dir)
        .env("PYTHONUNBUFFERED", "1")
        .env("VELUM_WORKSPACE_DIR", workspace_dir)
        .env("VELUM_ASSET_ROOTS", workspace_dir)
        .env("VELUM_FORGE_DISABLE_BG_UPDATER", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(|e| {
        LaunchError::Failed(format!("Failed to launch Velum Forge Python server: {e}"))
    })?;

    let url = format!("http://127.0.0.1:{port}");
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if let Ok(Some(exit)) = child.try_wait() {
            let mut err_buf = String::new();
            if let Some(mut stderr) = child.stderr.take() {
                let _ = stderr.read_to_string(&mut err_buf);
            }
            let trimmed = err_buf.trim();
            if trimmed.contains("No module named") && !is_venv {
                return Err(LaunchError::NeedsVenv(format!(
                    "Velum Forge's Python dependencies (Pillow/numpy/build123d) are not installed in .venv yet ({trimmed}). Click 'Provision Python .venv' below."
                )));
            }
            return Err(LaunchError::Failed(if trimmed.is_empty() {
                format!("Velum Forge exited immediately with {exit}.")
            } else {
                trimmed.chars().take(480).collect()
            }));
        }

        if std::net::TcpStream::connect_timeout(
            &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
            Duration::from_millis(120),
        )
        .is_ok()
        {
            if let Ok(mut guard) = server_slot.lock() {
                *guard = Some(ForgeServerProcess { child });
            }
            return Ok((port, url));
        }
        std::thread::sleep(Duration::from_millis(140));
    }

    let _ = child.kill();
    let _ = child.wait();
    Err(LaunchError::Failed(
        "Timed out waiting for Velum Forge Studio HTTP server to listen on localhost.".into(),
    ))
}

fn ensure_forge_venv_lightweight(forge_dir: &Path) -> Result<(), String> {
    let base_py = ["python", "python3"]
        .into_iter()
        .find(|cand| {
            hidden_cmd(cand)
                .arg("--version")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        })
        .ok_or_else(|| "System Python 3 was not found in PATH.".to_owned())?;

    let venv_dir = forge_dir.join(".venv");
    #[cfg(windows)]
    let venv_py = venv_dir.join("Scripts").join("python.exe");
    #[cfg(not(windows))]
    let venv_py = venv_dir.join("bin").join("python");

    if !venv_py.is_file() {
        let mk = hidden_cmd(base_py)
            .args(["-m", "venv"])
            .arg(&venv_dir)
            .current_dir(forge_dir)
            .output()
            .map_err(|e| format!("Failed creating .venv: {e}"))?;
        if !mk.status.success() {
            return Err(String::from_utf8_lossy(&mk.stderr).trim().to_owned());
        }
    }

    let pip = hidden_cmd(&venv_py)
        .args([
            "-m",
            "pip",
            "install",
            "--disable-pip-version-check",
            "--quiet",
            "pillow",
            "numpy",
        ])
        .current_dir(forge_dir)
        .output()
        .map_err(|e| format!("Failed installing Forge Python deps: {e}"))?;
    if !pip.status.success() {
        let stderr = String::from_utf8_lossy(&pip.stderr);
        let tail: String = stderr
            .trim()
            .chars()
            .rev()
            .take(360)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        return Err(if tail.is_empty() {
            "pip install pillow numpy failed.".into()
        } else {
            tail
        });
    }
    Ok(())
}

fn run_forge_installer_script(forge_dir: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        let script = forge_dir.join("install.ps1");
        if !script.is_file() {
            return Err(format!(
                "Installer script not found at {}",
                script.display()
            ));
        }
        let out = hidden_cmd("powershell.exe")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&script)
            .arg("-InstallDir")
            .arg(forge_dir)
            .current_dir(forge_dir)
            .output()
            .map_err(|e| format!("Could not run install.ps1: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let stdout = String::from_utf8_lossy(&out.stdout);
            let tail = if !stderr.trim().is_empty() {
                stderr.trim()
            } else {
                stdout.trim()
            };
            Err(tail
                .chars()
                .rev()
                .take(400)
                .collect::<String>()
                .chars()
                .rev()
                .collect())
        }
    }
    #[cfg(not(windows))]
    {
        let script = forge_dir.join("install.sh");
        if !script.is_file() {
            return Err(format!(
                "Installer script not found at {}",
                script.display()
            ));
        }
        let out = Command::new("bash")
            .arg(&script)
            .current_dir(forge_dir)
            .output()
            .map_err(|e| format!("Could not run install.sh: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
        }
    }
}

fn read_local_git_info(dir: &Path) -> ForgeGitInfo {
    let mut info = ForgeGitInfo::default();
    if dir.join(".git").exists() {
        if let Some(sha) = git_stdout(dir, &["rev-parse", "HEAD"]) {
            info.local_short = sha.chars().take(7).collect();
            info.local_sha = sha;
        }
    } else if let Ok(marker) = std::fs::read_to_string(dir.join(COMMIT_MARKER_FILE)) {
        let sha = marker.trim().to_owned();
        info.local_short = sha.chars().take(7).collect();
        info.local_sha = sha;
    }
    info
}

#[derive(Deserialize)]
struct GitHubCommitResponse {
    sha: String,
    commit: GitHubCommitInner,
}

#[derive(Deserialize)]
struct GitHubCommitInner {
    message: String,
}

fn fetch_remote_main_commit() -> Result<(String, String), String> {
    let client = http_client()?;
    let resp = client
        .get(FORGE_COMMIT_API_URL)
        .header("Accept", "application/vnd.github+json")
        .send()
        .map_err(|e| format!("Network error reaching GitHub: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "GitHub API returned HTTP {}",
            resp.status().as_u16()
        ));
    }
    let raw = resp
        .text()
        .map_err(|e| format!("Failed reading GitHub commit payload: {e}"))?;
    let parsed: GitHubCommitResponse =
        serde_json::from_str(&raw).map_err(|e| format!("Invalid GitHub commit payload: {e}"))?;
    let subject = parsed
        .commit
        .message
        .lines()
        .next()
        .unwrap_or_default()
        .to_owned();
    Ok((parsed.sha, subject))
}

enum RemoteCommitCheck {
    NotModified,
    Commit { sha: String, subject: String },
}

enum AutoSyncOutcome {
    UpToDate(ForgeGitInfo),
    Deferred {
        info: ForgeGitInfo,
        reason: String,
    },
    Updated {
        dir: PathBuf,
        info: ForgeGitInfo,
        summary: String,
    },
    Failed(String),
}

fn fetch_remote_main_commit_etag(
    etag_slot: &Arc<Mutex<Option<String>>>,
) -> Result<RemoteCommitCheck, String> {
    let client = http_client()?;
    let mut req = client
        .get(FORGE_COMMIT_API_URL)
        .header("Accept", "application/vnd.github+json");
    if let Ok(guard) = etag_slot.lock() {
        if let Some(etag) = guard.as_deref() {
            req = req.header("If-None-Match", etag);
        }
    }
    let resp = req
        .send()
        .map_err(|e| format!("Network error reaching GitHub: {e}"))?;
    if resp.status().as_u16() == 304 {
        return Ok(RemoteCommitCheck::NotModified);
    }
    if !resp.status().is_success() {
        return Err(format!(
            "GitHub API returned HTTP {}",
            resp.status().as_u16()
        ));
    }
    if let Some(etag) = resp
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_owned())
    {
        if let Ok(mut guard) = etag_slot.lock() {
            *guard = Some(etag);
        }
    }
    let raw = resp
        .text()
        .map_err(|e| format!("Failed reading GitHub commit payload: {e}"))?;
    let parsed: GitHubCommitResponse =
        serde_json::from_str(&raw).map_err(|e| format!("Invalid GitHub commit payload: {e}"))?;
    let subject = parsed
        .commit
        .message
        .lines()
        .next()
        .unwrap_or_default()
        .to_owned();
    Ok(RemoteCommitCheck::Commit {
        sha: parsed.sha,
        subject,
    })
}

/// Checks whether tracked files in the git checkout have uncommitted modifications.
/// Untracked files (`.venv`, generated asset renders, logs) are ignored so they never
/// permanently block Velum Forge auto-updates.
fn is_git_dirty(dir: &Path) -> bool {
    if !dir.join(".git").exists() {
        return false;
    }
    git_stdout(dir, &["status", "--porcelain", "--untracked-files=no"]).is_some()
}

fn git_current_branch(dir: &Path) -> Option<String> {
    if !dir.join(".git").exists() {
        return None;
    }
    git_stdout(dir, &["rev-parse", "--abbrev-ref", "HEAD"])
}

fn is_auto_updatable_branch(branch: Option<&str>) -> bool {
    matches!(branch, None | Some("main") | Some("HEAD"))
}

fn parse_ls_remote_main_sha(output: &str) -> Option<String> {
    for line in output.lines() {
        let mut parts = line.split_whitespace();
        let sha = parts.next()?;
        let reference = parts.next().unwrap_or_default();
        if (reference == "refs/heads/main" || reference == "HEAD")
            && sha.len() == 40
            && sha.chars().all(|c| c.is_ascii_hexdigit())
        {
            return Some(sha.to_owned());
        }
    }
    None
}

fn fetch_remote_main_sha_via_git(dir: Option<&Path>) -> Option<String> {
    let mut cmd = hidden_cmd("git");
    if let Some(d) = dir.filter(|p| p.join(".git").exists()) {
        cmd.arg("-C")
            .arg(d)
            .args(["ls-remote", "origin", "refs/heads/main"]);
    } else {
        cmd.args(["ls-remote", FORGE_REPO_URL, "refs/heads/main"]);
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    parse_ls_remote_main_sha(&String::from_utf8_lossy(&out.stdout))
}

fn is_git_shallow(dir: &Path) -> bool {
    git_stdout(dir, &["rev-parse", "--is-shallow-repository"]).as_deref() == Some("true")
}

/// Keeps an installed `velumix.velum-forge` VSX extension synchronized with the freshly
/// updated `velum-forge/vscode-extension` sources (only when that extension is already installed).
fn sync_installed_vsx_extension(forge_dir: &Path) {
    let src_dir = forge_dir.join("vscode-extension");
    if !src_dir.join("extension.js").is_file() {
        return;
    }
    let Some(local) = std::env::var_os("LOCALAPPDATA") else {
        return;
    };
    let dst_dir = PathBuf::from(local)
        .join("Velum Code GPUI")
        .join("extensions")
        .join("velumix.velum-forge")
        .join("extension");
    if !dst_dir.is_dir() {
        return;
    }
    for file in ["extension.js", "package.json", "README.md"] {
        let src = src_dir.join(file);
        if src.is_file() {
            let _ = std::fs::copy(&src, dst_dir.join(file));
        }
    }
}

/// Core git updater for a `velum-forge` checkout. Supports:
/// - normal `main` branches (`git merge --ff-only FETCH_HEAD`),
/// - detached `HEAD` git submodules (`git merge --ff-only FETCH_HEAD` + clean align fallback),
/// - shallow `--depth 1` clones and upstream squashes/force-pushes on clean managed/shallow checkouts.
///
/// Never clobbers tracked local edits or named feature branches.
fn update_git_checkout_to_origin_main(
    target_dir: &Path,
    allow_hard_align: bool,
) -> Result<(), String> {
    let branch = git_current_branch(target_dir);
    if !is_auto_updatable_branch(branch.as_deref()) {
        let b = branch.unwrap_or_else(|| "unknown".into());
        return Err(format!(
            "Checkout is on branch '{b}' — switch to 'main' before pulling Velum Forge updates."
        ));
    }
    if is_git_dirty(target_dir) {
        return Err(
            "Local uncommitted changes in tracked Velum Forge files — commit or stash before pulling."
                .into(),
        );
    }

    let shallow = is_git_shallow(target_dir);
    let mut fetch_args = vec!["fetch"];
    if shallow {
        fetch_args.extend(["--depth", "1"]);
    }
    fetch_args.extend(["origin", "main"]);
    let fetch = hidden_cmd("git")
        .arg("-C")
        .arg(target_dir)
        .args(&fetch_args)
        .output()
        .map_err(|e| format!("git fetch failed: {e}"))?;
    if !fetch.status.success() {
        return Err(String::from_utf8_lossy(&fetch.stderr).trim().to_owned());
    }

    // Fast-forward works cleanly on both `main` and detached `HEAD` submodules.
    let ff = hidden_cmd("git")
        .arg("-C")
        .arg(target_dir)
        .args(["merge", "--ff-only", "FETCH_HEAD"])
        .output()
        .map_err(|e| format!("git merge --ff-only failed: {e}"))?;
    if ff.status.success() {
        return Ok(());
    }

    // If `--ff-only` failed (e.g., shallow clone cut-off or upstream squash/force-push),
    // cleanly align managed or shallow checkouts, or checkouts with zero unpushed commits.
    let ahead = git_stdout(target_dir, &["rev-list", "--count", "FETCH_HEAD..HEAD"])
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(1);
    if allow_hard_align || shallow || ahead == 0 {
        let reset = hidden_cmd("git")
            .arg("-C")
            .arg(target_dir)
            .args(["reset", "--hard", "FETCH_HEAD"])
            .output()
            .map_err(|e| format!("git reset --hard failed: {e}"))?;
        if reset.status.success() {
            return Ok(());
        }
        return Err(String::from_utf8_lossy(&reset.stderr).trim().to_owned());
    }

    let err_msg = String::from_utf8_lossy(&ff.stderr).trim().to_owned();
    Err(if err_msg.is_empty() {
        "Local Velum Forge branch has diverged from origin/main — reconcile manually.".into()
    } else {
        err_msg
    })
}

fn same_canonical_path(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => a == b,
    }
}

#[derive(Deserialize)]
struct ForgeJobsListResponse {
    #[serde(default)]
    jobs: Vec<ForgeJobStatusEntry>,
}

#[derive(Deserialize)]
struct ForgeJobStatusEntry {
    #[serde(default)]
    status: String,
}

fn has_running_forge_jobs(base_url: &str) -> bool {
    let Ok(client) = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()
    else {
        return false;
    };
    let Ok(resp) = client.get(format!("{base_url}/api/jobs")).send() else {
        return false;
    };
    if !resp.status().is_success() {
        return false;
    }
    let Ok(raw) = resp.text() else {
        return false;
    };
    serde_json::from_str::<ForgeJobsListResponse>(&raw)
        .map(|list| list.jobs.iter().any(|j| j.status == "running"))
        .unwrap_or(false)
}

fn check_and_auto_sync(
    target_dir: &Path,
    active_url: Option<&str>,
    etag_slot: &Arc<Mutex<Option<String>>>,
    prev_info: &ForgeGitInfo,
    is_startup: bool,
) -> AutoSyncOutcome {
    let exists = is_valid_forge_dir(target_dir);
    let mut info = if exists {
        read_local_git_info(target_dir)
    } else {
        ForgeGitInfo::default()
    };
    info.checked_remote = true;

    let remote_check = match fetch_remote_main_commit_etag(etag_slot) {
        Ok(res) => res,
        Err(api_err) => {
            // Resilient fallback when GitHub REST API is rate-limited (403/429) or unreachable.
            if let Some(sha) = fetch_remote_main_sha_via_git(exists.then_some(target_dir)) {
                RemoteCommitCheck::Commit {
                    sha,
                    subject: String::new(),
                }
            } else {
                return AutoSyncOutcome::Failed(api_err);
            }
        }
    };

    match remote_check {
        RemoteCommitCheck::NotModified => {
            info.remote_sha = prev_info.remote_sha.clone();
            info.remote_short = prev_info.remote_short.clone();
            info.remote_subject = prev_info.remote_subject.clone();
        }
        RemoteCommitCheck::Commit { sha, subject } => {
            info.remote_short = sha.chars().take(7).collect();
            info.remote_sha = sha;
            info.remote_subject = subject;
        }
    }

    let needs_sync = !exists || (!info.remote_sha.is_empty() && info.local_sha != info.remote_sha);
    info.update_available = needs_sync;
    if !needs_sync {
        return AutoSyncOutcome::UpToDate(info);
    }

    if exists && target_dir.join(".git").exists() {
        let branch = git_current_branch(target_dir);
        if !is_auto_updatable_branch(branch.as_deref()) {
            let b = branch.unwrap_or_else(|| "unknown".into());
            return AutoSyncOutcome::Deferred {
                info,
                reason: format!("On branch '{b}' — switch to main to auto-update"),
            };
        }
    }

    if exists && is_git_dirty(target_dir) {
        return AutoSyncOutcome::Deferred {
            info,
            reason: "Local uncommitted changes in velum-forge — pull manually".into(),
        };
    }

    if let Some(url) = active_url {
        if has_running_forge_jobs(url) {
            return AutoSyncOutcome::Deferred {
                info,
                reason: "Deferred until active Forge pipeline job finishes".into(),
            };
        }
    }

    match sync_forge_from_github(target_dir) {
        Ok((dir, updated_info, _)) => {
            let short = if updated_info.local_short.is_empty() {
                "main".to_owned()
            } else {
                updated_info.local_short.clone()
            };
            let subj = if updated_info.remote_subject.is_empty() {
                String::new()
            } else {
                format!(" — {}", updated_info.remote_subject)
            };
            let when = if is_startup {
                "on startup"
            } else {
                "live from GitHub"
            };
            let summary = format!("Velum Forge auto-updated {when} (@{short}{subj}).");
            AutoSyncOutcome::Updated {
                dir,
                info: updated_info,
                summary,
            }
        }
        Err(err) => AutoSyncOutcome::Failed(err),
    }
}

fn check_remote_git_info(dir: Option<&Path>) -> ForgeGitInfo {
    let mut info = dir.map(read_local_git_info).unwrap_or_default();
    info.checked_remote = true;
    match fetch_remote_main_commit() {
        Ok((sha, subject)) => {
            info.remote_short = sha.chars().take(7).collect();
            info.remote_sha = sha;
            info.remote_subject = subject;
            info.update_available =
                !info.remote_sha.is_empty() && info.local_sha != info.remote_sha;
        }
        Err(err) => {
            if let Some(sha) = fetch_remote_main_sha_via_git(dir) {
                info.remote_short = sha.chars().take(7).collect();
                info.remote_sha = sha;
                info.update_available =
                    !info.remote_sha.is_empty() && info.local_sha != info.remote_sha;
            } else {
                info.error = Some(err);
            }
        }
    }
    info
}

fn sync_forge_from_github(target_dir: &Path) -> Result<(PathBuf, ForgeGitInfo, String), String> {
    let has_git_bin = hidden_cmd("git")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);

    let managed = managed_forge_dir();
    let is_managed = same_canonical_path(target_dir, &managed);

    if target_dir.join(".git").exists() && has_git_bin {
        update_git_checkout_to_origin_main(target_dir, is_managed)?;
        sync_installed_vsx_extension(target_dir);
        // Best-effort keep the managed fallback copy in sync too when updating a workspace submodule.
        if !is_managed && managed.join(".git").exists() && !is_git_dirty(&managed) {
            let _ = update_git_checkout_to_origin_main(&managed, true);
        }
        let info = check_remote_git_info(Some(target_dir));
        let msg = format!(
            "Updated Velum Forge from GitHub (@{}).",
            if info.local_short.is_empty() {
                "main"
            } else {
                &info.local_short
            }
        );
        return Ok((target_dir.to_path_buf(), info, msg));
    }

    if !target_dir.exists() && has_git_bin {
        if let Some(parent) = target_dir.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let clone = hidden_cmd("git")
            .args(["clone", "--branch", "main", "--depth", "1", FORGE_REPO_URL])
            .arg(target_dir)
            .output()
            .map_err(|e| format!("git clone failed: {e}"))?;
        if clone.status.success() {
            sync_installed_vsx_extension(target_dir);
            let info = check_remote_git_info(Some(target_dir));
            let msg = format!(
                "Cloned Velum Forge from GitHub (@{}).",
                if info.local_short.is_empty() {
                    "main"
                } else {
                    &info.local_short
                }
            );
            return Ok((target_dir.to_path_buf(), info, msg));
        }
    }

    // Fallback: download official GitHub main tarball (works even without Git installed!).
    let (remote_sha, remote_subject) = fetch_remote_main_commit()?;
    let client = reqwest::blocking::Client::builder()
        .user_agent("VelumCode-Forge/2.5")
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client
        .get(FORGE_TARBALL_URL)
        .send()
        .map_err(|e| format!("Failed downloading Velum Forge tarball: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "GitHub tarball returned HTTP {}",
            resp.status().as_u16()
        ));
    }
    let bytes = resp.bytes().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(target_dir).map_err(|e| e.to_string())?;
    // Remove stale Python modules inside velum_forge/ before unpacking while preserving .venv & user assets.
    let pkg_dir = target_dir.join("velum_forge");
    if pkg_dir.is_dir() {
        let _ = std::fs::remove_dir_all(&pkg_dir);
    }
    extract_github_tarball(&bytes, target_dir)?;
    let _ = std::fs::write(target_dir.join(COMMIT_MARKER_FILE), &remote_sha);
    sync_installed_vsx_extension(target_dir);

    let short: String = remote_sha.chars().take(7).collect();
    let info = ForgeGitInfo {
        local_sha: remote_sha.clone(),
        local_short: short.clone(),
        remote_sha,
        remote_short: short.clone(),
        remote_subject,
        update_available: false,
        deferred_reason: None,
        checked_remote: true,
        error: None,
    };
    Ok((
        target_dir.to_path_buf(),
        info,
        format!("Downloaded latest Velum Forge from GitHub (@{short})."),
    ))
}

fn extract_github_tarball(bytes: &[u8], dest: &Path) -> Result<(), String> {
    let gz = GzDecoder::new(bytes);
    let mut archive = Archive::new(gz);
    let entries = archive.entries().map_err(|e| e.to_string())?;
    for entry_res in entries {
        let mut entry = entry_res.map_err(|e| e.to_string())?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry.path().map_err(|e| e.to_string())?;
        let mut comps = path.components();
        // Strip GitHub's single top-level directory (`velumix-velum-forge-<sha>/`).
        let _ = comps.next();
        let rel: PathBuf = comps.collect();
        if rel.as_os_str().is_empty() || !is_safe_tar_rel_path(&rel) {
            continue;
        }
        let out_path = dest.join(&rel);
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        entry.unpack(&out_path).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn is_safe_tar_rel_path(rel: &Path) -> bool {
    if rel.is_absolute() {
        return false;
    }
    for comp in rel.components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return false,
        }
    }
    true
}

fn git_stdout(dir: &Path, args: &[&str]) -> Option<String> {
    let out = hidden_cmd("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

fn hidden_cmd<S: AsRef<std::ffi::OsStr>>(program: S) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

fn http_client() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .user_agent("VelumCode-Forge/2.5")
        .timeout(Duration::from_secs(10))
        .connect_timeout(Duration::from_secs(6))
        .build()
        .map_err(|e| e.to_string())
}

fn post_json_fire_and_forget<T: Serialize>(url: &str, body: &T) -> Result<(), String> {
    let payload = serde_json::to_string(body).map_err(|e| e.to_string())?;
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
        .map_err(|e| e.to_string())?;
    let _ = client
        .post(url)
        .header("Content-Type", "application/json")
        .body(payload)
        .send();
    Ok(())
}

fn parse_ipc_command(raw: &str) -> Result<ForgeIpcCommand, serde_json::Error> {
    serde_json::from_str::<ForgeIpcCommand>(raw)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{
        git_stdout, hidden_cmd, is_auto_updatable_branch, is_git_dirty, is_safe_tar_rel_path,
        parse_ipc_command, parse_ls_remote_main_sha, update_git_checkout_to_origin_main,
        ForgeIpcCommand,
    };

    fn run_git_ok(dir: &Path, args: &[&str]) {
        let out = hidden_cmd("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .expect("git spawn");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn parses_send_to_agent_ipc() {
        let raw = r#"{"type":"send_to_agent","title":"Build CMP9","prompt":"Build it","asset_dir":"C:/tmp"}"#;
        let parsed = parse_ipc_command(raw).expect("valid ipc");
        match parsed {
            ForgeIpcCommand::SendToAgent {
                title,
                prompt,
                asset_dir,
            } => {
                assert_eq!(title, "Build CMP9");
                assert_eq!(prompt, "Build it");
                assert_eq!(asset_dir, "C:/tmp");
            }
            _ => panic!("expected SendToAgent"),
        }
    }

    #[test]
    fn parses_send_to_roblox_ipc() {
        let raw = r#"{"type":"send_to_roblox","asset_name":"cmp9","title":"CMP9","model_path":"C:/proj/assets/roblox/cmp9/cmp9.fbx","staged_dir":"C:/proj/assets/roblox/cmp9","textures":["C:/proj/assets/roblox/cmp9/textures/albedo.png"],"dimensions_studs":[2.5,1.2,0.4]}"#;
        let parsed = parse_ipc_command(raw).expect("valid roblox ipc");
        match parsed {
            ForgeIpcCommand::SendToRoblox {
                asset_name,
                textures,
                dimensions_studs,
                ..
            } => {
                assert_eq!(asset_name, "cmp9");
                assert_eq!(textures.len(), 1);
                assert_eq!(dimensions_studs, Some([2.5, 1.2, 0.4]));
            }
            _ => panic!("expected SendToRoblox"),
        }
    }

    #[test]
    fn rejects_tar_path_traversal() {
        assert!(is_safe_tar_rel_path(Path::new("velum_forge/ui/index.html")));
        assert!(!is_safe_tar_rel_path(Path::new("../evil.py")));
        assert!(!is_safe_tar_rel_path(Path::new("a/../../evil.py")));
    }

    #[test]
    fn parses_ls_remote_main_sha_output() {
        let sample = "6327c77b1f07bff91b9bfb292240483bb3d6ae0c\trefs/heads/main\n";
        assert_eq!(
            parse_ls_remote_main_sha(sample).as_deref(),
            Some("6327c77b1f07bff91b9bfb292240483bb3d6ae0c")
        );
        assert!(parse_ls_remote_main_sha("not-a-sha\trefs/heads/main").is_none());
    }

    #[test]
    fn branch_guard_allows_main_and_detached_head_only() {
        assert!(is_auto_updatable_branch(Some("main")));
        assert!(is_auto_updatable_branch(Some("HEAD")));
        assert!(is_auto_updatable_branch(None));
        assert!(!is_auto_updatable_branch(Some("feat/my-branch")));
    }

    #[test]
    fn auto_update_handles_detached_head_untracked_files_and_squashed_shallow_clone() {
        let root = std::env::temp_dir().join(format!(
            "velum-forge-autoupdate-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let upstream = root.join("upstream");
        let detached = root.join("detached_sub");
        let shallow = root.join("shallow_managed");
        std::fs::create_dir_all(&upstream).unwrap();

        // Create upstream repo with initial commit on main.
        run_git_ok(&upstream, &["init", "-b", "main"]);
        run_git_ok(&upstream, &["config", "user.email", "test@velum.local"]);
        run_git_ok(&upstream, &["config", "user.name", "Velum Test"]);
        std::fs::write(upstream.join("ver.txt"), "v1\n").unwrap();
        run_git_ok(&upstream, &["add", "."]);
        run_git_ok(&upstream, &["commit", "-m", "v1"]);

        // Clone detached (submodule-style) and shallow (--depth 1 managed-style).
        let up_url = format!("file:///{}", upstream.to_string_lossy().replace('\\', "/"));
        let out = hidden_cmd("git")
            .args(["clone", "--branch", "main", &up_url])
            .arg(&detached)
            .output()
            .unwrap();
        assert!(out.status.success());
        run_git_ok(&detached, &["checkout", "--detach", "HEAD"]);
        // Add an untracked file — must NOT block auto-update.
        std::fs::write(detached.join("local_untracked.log"), "ok\n").unwrap();
        assert!(!is_git_dirty(&detached));

        let out = hidden_cmd("git")
            .args(["clone", "--branch", "main", "--depth", "1", &up_url])
            .arg(&shallow)
            .output()
            .unwrap();
        assert!(out.status.success());

        // Advance upstream with a new commit, then force-rewrite main (simulating squash).
        std::fs::write(upstream.join("ver.txt"), "v2.5\n").unwrap();
        run_git_ok(&upstream, &["add", "."]);
        run_git_ok(&upstream, &["commit", "-m", "v2.5"]);
        let target_sha = git_stdout(&upstream, &["rev-parse", "HEAD"]).unwrap();

        // Detached submodule updates cleanly via ff-only!
        update_git_checkout_to_origin_main(&detached, false).expect("detached update");
        assert_eq!(
            git_stdout(&detached, &["rev-parse", "HEAD"]).as_deref(),
            Some(target_sha.as_str())
        );

        // Now simulate a force-pushed / squashed history on upstream!
        run_git_ok(&upstream, &["commit", "--amend", "-m", "v2.5 squashed"]);
        let squashed_sha = git_stdout(&upstream, &["rev-parse", "HEAD"]).unwrap();
        assert_ne!(squashed_sha, target_sha);

        // Managed shallow clone auto-updates cleanly across squashed main!
        update_git_checkout_to_origin_main(&shallow, true).expect("shallow squash update");
        assert_eq!(
            git_stdout(&shallow, &["rev-parse", "HEAD"]).as_deref(),
            Some(squashed_sha.as_str())
        );
        assert_eq!(
            std::fs::read_to_string(shallow.join("ver.txt"))
                .unwrap()
                .trim(),
            "v2.5"
        );

        // Feature branch must be refused safely.
        run_git_ok(&detached, &["checkout", "-b", "feat/local-work"]);
        assert!(update_git_checkout_to_origin_main(&detached, false).is_err());

        // Tracked dirty file on main must be refused safely.
        run_git_ok(&shallow, &["checkout", "main"]);
        std::fs::write(shallow.join("ver.txt"), "dirty\n").unwrap();
        assert!(is_git_dirty(&shallow));
        assert!(update_git_checkout_to_origin_main(&shallow, true).is_err());

        let _ = std::fs::remove_dir_all(&root);
    }
}
