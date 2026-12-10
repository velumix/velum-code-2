//! Rust-side manager for the scoped Node.js VS Code Extension Host sidecar
//! (`app/ext-host/host.cjs`).
//!
//! Spawns one persistent `node` process per workspace over line-delimited JSON-RPC 2.0,
//! activates installed VS Code `.vsix` extensions (such as `Google.colab`), forwards
//! interactive UI prompts (`QuickPick`, `InputBox`, messages, `openExternal`, status bar)
//! to GPUI, and proxies Jupyter kernel execution through extension-provided transports
//! (including Colab's authenticated `colabProxyWebSocket`).
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use futures::channel::{mpsc, oneshot};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::jupyter::{CellExecutionEvent, NotebookOutput};

const HOST_SCRIPT: &str = include_str!("../ext-host/host.cjs");

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickPickItemData {
    pub index: usize,
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub separator: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtStatusBarItem {
    pub text: String,
    #[serde(default)]
    pub tooltip: String,
    #[serde(default)]
    pub command: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtJupyterServer {
    pub collection_id: String,
    pub collection_label: String,
    pub id: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtJupyterCommand {
    pub collection_id: String,
    pub collection_label: String,
    pub label: String,
    pub clean_label: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct JupyterListing {
    #[serde(default)]
    pub servers: Vec<ExtJupyterServer>,
    #[serde(default)]
    pub commands: Vec<ExtJupyterCommand>,
}

#[derive(Clone, Debug)]
pub enum ExtHostEvent {
    QuickPickRequest {
        id: u64,
        title: String,
        placeholder: String,
        can_pick_many: bool,
        items: Vec<QuickPickItemData>,
    },
    InputBoxRequest {
        id: u64,
        title: String,
        prompt: String,
        placeholder: String,
        value: String,
        password: bool,
    },
    MessageRequest {
        id: u64,
        level: String,
        message: String,
        detail: String,
        actions: Vec<String>,
    },
    OpenExternal {
        id: u64,
        url: String,
    },
    Progress {
        title: String,
        active: bool,
    },
    StatusBarUpdate(Vec<ExtStatusBarItem>),
    JupyterCellEvent {
        cell_id: String,
        event: CellExecutionEvent,
    },
    CommandsChanged(Vec<String>),
    Log {
        level: String,
        channel: String,
        message: String,
    },
}

type PendingMap = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

struct HostProcess {
    stdin: Arc<Mutex<ChildStdin>>,
    next_id: AtomicU64,
    pending: PendingMap,
    alive: Arc<AtomicBool>,
    child: Mutex<Child>,
}

impl Drop for HostProcess {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl HostProcess {
    fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    fn spawn(
        workspace: &Path,
        events_tx: mpsc::UnboundedSender<ExtHostEvent>,
    ) -> Result<Arc<Self>, String> {
        let node = resolve_node_binary().ok_or_else(|| {
            "Node.js (v18+) is required to run VS Code extensions like Google Colab.".to_owned()
        })?;
        let state_dir = ext_host_state_dir();
        std::fs::create_dir_all(&state_dir)
            .map_err(|e| format!("Failed to create ext-host state dir: {e}"))?;
        let script_path = state_dir.join("host.cjs");
        let needs_write = std::fs::read(&script_path)
            .map(|existing| existing != HOST_SCRIPT.as_bytes())
            .unwrap_or(true);
        if needs_write {
            let tmp_path = state_dir.join(format!("host.cjs.{}.tmp", std::process::id()));
            std::fs::write(&tmp_path, HOST_SCRIPT.as_bytes())
                .map_err(|e| format!("Failed to stage ext-host script: {e}"))?;
            if let Err(rename_err) = std::fs::rename(&tmp_path, &script_path) {
                let _ = std::fs::remove_file(&tmp_path);
                std::fs::write(&script_path, HOST_SCRIPT.as_bytes())
                    .map_err(|e| format!("Failed to write ext-host script ({rename_err}): {e}"))?;
            }
        }

        let mut cmd = Command::new(&node);
        cmd.arg(&script_path)
            .arg("--state-dir")
            .arg(&state_dir)
            .arg("--workspace")
            .arg(workspace)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to spawn Node.js extension host ({node}): {e}"))?;
        let stdin = Arc::new(Mutex::new(
            child
                .stdin
                .take()
                .ok_or_else(|| "Extension host stdin unavailable".to_owned())?,
        ));
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Extension host stdout unavailable".to_owned())?;
        if let Some(stderr) = child.stderr.take() {
            let err_tx = events_tx.clone();
            let _ = std::thread::Builder::new()
                .name("velum-ext-host-stderr".into())
                .spawn(move || {
                    let mut reader = BufReader::new(stderr);
                    let mut line = String::new();
                    loop {
                        line.clear();
                        match reader.read_line(&mut line) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {
                                let trimmed = line.trim();
                                if !trimmed.is_empty() {
                                    let _ = err_tx.unbounded_send(ExtHostEvent::Log {
                                        level: "error".into(),
                                        channel: "ext-host".into(),
                                        message: trimmed.to_owned(),
                                    });
                                }
                            }
                        }
                    }
                });
        }
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let alive = Arc::new(AtomicBool::new(true));

        let reader_pending = pending.clone();
        let reader_alive = alive.clone();
        let reader_stdin = stdin.clone();
        let _ = std::thread::Builder::new()
            .name("velum-ext-host-read".into())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut line = String::new();
                loop {
                    line.clear();
                    match reader.read_line(&mut line) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
                                continue;
                            };
                            if let Some(method) = msg.get("method").and_then(Value::as_str) {
                                let id = msg.get("id").and_then(Value::as_u64);
                                if method == "host/protectSecret" {
                                    if let Some(id) = id {
                                        let plaintext = msg
                                            .get("params")
                                            .and_then(|p| p.get("plaintext"))
                                            .and_then(Value::as_str)
                                            .unwrap_or_default();
                                        let reply = match protect_secret(plaintext) {
                                            Ok(ciphertext) => json!({
                                                "jsonrpc": "2.0",
                                                "id": id,
                                                "result": { "ciphertext": ciphertext },
                                            }),
                                            Err(err) => json!({
                                                "jsonrpc": "2.0",
                                                "id": id,
                                                "error": { "code": -32000, "message": err },
                                            }),
                                        };
                                        let _ = write_json_line(&reader_stdin, &reply);
                                    }
                                    continue;
                                }
                                if method == "host/unprotectSecret" {
                                    if let Some(id) = id {
                                        let ciphertext = msg
                                            .get("params")
                                            .and_then(|p| p.get("ciphertext"))
                                            .and_then(Value::as_str)
                                            .unwrap_or_default();
                                        let reply = match unprotect_secret(ciphertext) {
                                            Ok(plaintext) => json!({
                                                "jsonrpc": "2.0",
                                                "id": id,
                                                "result": { "plaintext": plaintext },
                                            }),
                                            Err(err) => json!({
                                                "jsonrpc": "2.0",
                                                "id": id,
                                                "error": { "code": -32000, "message": err },
                                            }),
                                        };
                                        let _ = write_json_line(&reader_stdin, &reply);
                                    }
                                    continue;
                                }
                                if let Some(ev) = parse_host_event(method, id, msg.get("params")) {
                                    let _ = events_tx.unbounded_send(ev);
                                }
                            } else if let Some(id) = msg.get("id").and_then(Value::as_u64) {
                                if let Some(tx) = reader_pending
                                    .lock()
                                    .ok()
                                    .and_then(|mut map| map.remove(&id))
                                {
                                    if let Some(err) = msg.get("error") {
                                        let m = err
                                            .get("message")
                                            .and_then(Value::as_str)
                                            .unwrap_or("Extension host error")
                                            .to_owned();
                                        let _ = tx.send(Err(m));
                                    } else {
                                        let _ = tx.send(Ok(msg
                                            .get("result")
                                            .cloned()
                                            .unwrap_or(Value::Null)));
                                    }
                                }
                            }
                        }
                    }
                }
                reader_alive.store(false, Ordering::Release);
                if let Ok(mut map) = reader_pending.lock() {
                    for (_, tx) in map.drain() {
                        let _ = tx.send(Err("Extension host process exited".into()));
                    }
                }
            });

        Ok(Arc::new(Self {
            stdin,
            next_id: AtomicU64::new(1),
            pending,
            alive,
            child: Mutex::new(child),
        }))
    }

    fn send_line(&self, value: &Value) -> Result<(), String> {
        let mut line = serde_json::to_string(value)
            .map_err(|e| format!("Failed to encode RPC message: {e}"))?;
        line.push('\n');
        let mut guard = self
            .stdin
            .lock()
            .map_err(|_| "Extension host stdin lock poisoned".to_owned())?;
        guard
            .write_all(line.as_bytes())
            .and_then(|()| guard.flush())
            .map_err(|e| {
                self.alive.store(false, Ordering::Release);
                format!("Failed to write to extension host: {e}")
            })
    }

    fn request(&self, method: &str, params: Value) -> oneshot::Receiver<Result<Value, String>> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        if let Ok(mut map) = self.pending.lock() {
            map.insert(id, tx);
        }
        let msg = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        if let Err(err) = self.send_line(&msg) {
            if let Ok(mut map) = self.pending.lock() {
                if let Some(tx) = map.remove(&id) {
                    let _ = tx.send(Err(err));
                }
            }
        }
        rx
    }

    fn reply(&self, id: u64, result: Value) {
        let msg = json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result,
        });
        let _ = self.send_line(&msg);
    }
}

pub struct ExtHostManager {
    workspace: Mutex<PathBuf>,
    spawn_lock: Mutex<()>,
    process: Mutex<Option<Arc<HostProcess>>>,
    events_tx: mpsc::UnboundedSender<ExtHostEvent>,
}

impl ExtHostManager {
    pub fn new(workspace: PathBuf) -> (Arc<Self>, mpsc::UnboundedReceiver<ExtHostEvent>) {
        let (events_tx, events_rx) = mpsc::unbounded();
        let mgr = Arc::new(Self {
            workspace: Mutex::new(workspace),
            spawn_lock: Mutex::new(()),
            process: Mutex::new(None),
            events_tx,
        });
        (mgr, events_rx)
    }

    pub fn restart(&self) {
        let old = self.process.lock().ok().and_then(|mut slot| slot.take());
        if let Some(proc) = old {
            std::thread::spawn(move || drop(proc));
        }
    }

    pub fn set_workspace(&self, workspace: PathBuf) {
        let changed = {
            let Ok(mut cur) = self.workspace.lock() else {
                return;
            };
            if *cur == workspace {
                false
            } else {
                *cur = workspace;
                true
            }
        };
        if changed {
            self.restart();
        }
    }

    fn ensure_process(&self) -> Result<Arc<HostProcess>, String> {
        {
            let guard = self
                .process
                .lock()
                .map_err(|_| "ExtHost lock poisoned".to_owned())?;
            if let Some(proc) = guard.as_ref() {
                if proc.is_alive() {
                    return Ok(proc.clone());
                }
            }
        }
        // Serialize concurrent spawns so parallel activate_extension calls share one Node process.
        let _spawn_guard = self
            .spawn_lock
            .lock()
            .map_err(|_| "ExtHost spawn lock poisoned".to_owned())?;
        {
            let guard = self
                .process
                .lock()
                .map_err(|_| "ExtHost lock poisoned".to_owned())?;
            if let Some(proc) = guard.as_ref() {
                if proc.is_alive() {
                    return Ok(proc.clone());
                }
            }
        }
        let ws = self
            .workspace
            .lock()
            .map_err(|_| "Workspace lock poisoned".to_owned())?
            .clone();
        let spawned = HostProcess::spawn(&ws, self.events_tx.clone())?;
        if let Ok(mut guard) = self.process.lock() {
            *guard = Some(spawned.clone());
        }
        Ok(spawned)
    }

    pub fn reply_ui(&self, id: u64, result: Value) {
        if let Ok(guard) = self.process.lock() {
            if let Some(proc) = guard.as_ref() {
                proc.reply(id, result);
            }
        }
    }

    pub fn activate_extension(
        self: &Arc<Self>,
        id: String,
        install_dir: String,
        main_rel: Option<String>,
    ) -> oneshot::Receiver<Result<Value, String>> {
        let this = self.clone();
        let (tx, rx) = oneshot::channel();
        std::thread::spawn(move || {
            let res = match this.ensure_process() {
                Ok(proc) => {
                    let r = proc.request(
                        "ext/activate",
                        json!({
                            "id": id,
                            "installDir": install_dir,
                            "mainRel": main_rel,
                        }),
                    );
                    futures::executor::block_on(r)
                        .unwrap_or_else(|_| Err("Extension host closed".into()))
                }
                Err(e) => Err(e),
            };
            let _ = tx.send(res);
        });
        rx
    }

    pub fn list_jupyter(self: &Arc<Self>) -> oneshot::Receiver<Result<JupyterListing, String>> {
        let this = self.clone();
        let (tx, rx) = oneshot::channel();
        std::thread::spawn(move || {
            let res = match this.ensure_process() {
                Ok(proc) => {
                    let r = proc.request("jupyter/list", json!({}));
                    match futures::executor::block_on(r) {
                        Ok(Ok(val)) => serde_json::from_value::<JupyterListing>(val)
                            .map_err(|e| format!("Invalid jupyter/list response: {e}")),
                        Ok(Err(e)) => Err(e),
                        Err(_) => Err("Extension host closed".into()),
                    }
                }
                Err(e) => Err(e),
            };
            let _ = tx.send(res);
        });
        rx
    }

    pub fn run_jupyter_command(
        self: &Arc<Self>,
        collection_id: String,
        label: String,
    ) -> oneshot::Receiver<Result<Option<ExtJupyterServer>, String>> {
        let this = self.clone();
        let (tx, rx) = oneshot::channel();
        std::thread::spawn(move || {
            let res = match this.ensure_process() {
                Ok(proc) => {
                    let r = proc.request(
                        "jupyter/runCommand",
                        json!({
                            "collectionId": collection_id,
                            "label": label,
                        }),
                    );
                    match futures::executor::block_on(r) {
                        Ok(Ok(val)) => {
                            let srv = val.get("server").cloned().unwrap_or(Value::Null);
                            if srv.is_null() {
                                Ok(None)
                            } else {
                                serde_json::from_value::<ExtJupyterServer>(srv)
                                    .map(Some)
                                    .map_err(|e| format!("Invalid server payload: {e}"))
                            }
                        }
                        Ok(Err(e)) => Err(e),
                        Err(_) => Err("Extension host closed".into()),
                    }
                }
                Err(e) => Err(e),
            };
            let _ = tx.send(res);
        });
        rx
    }

    pub fn execute_jupyter_cell(
        self: &Arc<Self>,
        collection_id: String,
        server_id: String,
        cell_id: String,
        code: String,
    ) {
        let this = self.clone();
        std::thread::spawn(move || {
            let proc = match this.ensure_process() {
                Ok(p) => p,
                Err(err) => {
                    let _ = this
                        .events_tx
                        .unbounded_send(ExtHostEvent::JupyterCellEvent {
                            cell_id,
                            event: CellExecutionEvent::Finished {
                                ok: false,
                                error: Some(err),
                            },
                        });
                    return;
                }
            };
            let rx = proc.request(
                "jupyter/executeCell",
                json!({
                    "collectionId": collection_id,
                    "serverId": server_id,
                    "cellId": cell_id,
                    "code": code,
                }),
            );
            let _ = futures::executor::block_on(rx);
        });
    }

    pub fn interrupt_jupyter(self: &Arc<Self>, collection_id: String, server_id: String) {
        let this = self.clone();
        std::thread::spawn(move || {
            if let Ok(proc) = this.ensure_process() {
                let rx = proc.request(
                    "jupyter/interrupt",
                    json!({
                        "collectionId": collection_id,
                        "serverId": server_id,
                    }),
                );
                let _ = futures::executor::block_on(rx);
            }
        });
    }

    pub fn restart_jupyter(
        self: &Arc<Self>,
        collection_id: String,
        server_id: String,
    ) -> oneshot::Receiver<Result<(), String>> {
        let this = self.clone();
        let (tx, rx) = oneshot::channel();
        std::thread::spawn(move || {
            let res = match this.ensure_process() {
                Ok(proc) => {
                    let r = proc.request(
                        "jupyter/restart",
                        json!({
                            "collectionId": collection_id,
                            "serverId": server_id,
                        }),
                    );
                    match futures::executor::block_on(r) {
                        Ok(Ok(_)) => Ok(()),
                        Ok(Err(e)) => Err(e),
                        Err(_) => Err("Extension host closed".into()),
                    }
                }
                Err(e) => Err(e),
            };
            let _ = tx.send(res);
        });
        rx
    }

    pub fn execute_command(self: &Arc<Self>, command: String) {
        let this = self.clone();
        std::thread::spawn(move || {
            if let Ok(proc) = this.ensure_process() {
                let rx = proc.request("ext/executeCommand", json!({ "command": command }));
                let _ = futures::executor::block_on(rx);
            }
        });
    }

    /// Sends one JSON-RPC request to the Node.js extension host and blocks until
    /// a reply arrives or `timeout` elapses. Intended for worker/MCP threads.
    pub fn call_blocking(
        &self,
        method: &str,
        params: Value,
        timeout: std::time::Duration,
    ) -> Result<Value, String> {
        let proc = self.ensure_process()?;
        let rx = proc.request(method, params);
        let (done_tx, done_rx) = std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let res = futures::executor::block_on(rx)
                .unwrap_or_else(|_| Err("Extension host closed".into()));
            let _ = done_tx.send(res);
        });
        match done_rx.recv_timeout(timeout) {
            Ok(res) => res,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(format!(
                "Extension host RPC '{method}' timed out after {}s.",
                timeout.as_secs()
            )),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                Err("Extension host disconnected.".into())
            }
        }
    }

    pub fn activate_extension_sync(
        &self,
        id: &str,
        install_dir: &str,
        main_rel: Option<&str>,
    ) -> Result<Value, String> {
        self.call_blocking(
            "ext/activate",
            json!({
                "id": id,
                "installDir": install_dir,
                "mainRel": main_rel,
            }),
            std::time::Duration::from_secs(30),
        )
    }

    pub fn colab_status_sync(&self) -> Result<Value, String> {
        self.call_blocking(
            "jupyter/status",
            json!({}),
            std::time::Duration::from_secs(20),
        )
    }

    pub fn run_jupyter_command_sync(
        &self,
        collection_id: &str,
        label: &str,
        auto_pick: &[Value],
        timeout: std::time::Duration,
    ) -> Result<Option<ExtJupyterServer>, String> {
        let val = self.call_blocking(
            "jupyter/runCommand",
            json!({
                "collectionId": collection_id,
                "label": label,
                "autoPick": auto_pick,
            }),
            timeout,
        )?;
        let srv = val.get("server").cloned().unwrap_or(Value::Null);
        if srv.is_null() {
            Ok(None)
        } else {
            serde_json::from_value::<ExtJupyterServer>(srv)
                .map(Some)
                .map_err(|e| format!("Invalid server payload: {e}"))
        }
    }

    pub fn execute_command_sync(
        &self,
        command: &str,
        args: &[Value],
        auto_pick: &[Value],
        timeout: std::time::Duration,
    ) -> Result<Value, String> {
        self.call_blocking(
            "ext/executeCommand",
            json!({
                "command": command,
                "args": args,
                "autoPick": auto_pick,
            }),
            timeout,
        )
    }

    pub fn execute_jupyter_sync(
        &self,
        collection_id: &str,
        server_id: &str,
        code: &str,
        timeout_ms: u64,
        max_output_chars: usize,
        background: bool,
    ) -> Result<Value, String> {
        let rpc_timeout = if background {
            std::time::Duration::from_secs(45)
        } else {
            std::time::Duration::from_millis(timeout_ms.saturating_add(15_000))
        };
        self.call_blocking(
            "jupyter/executeSync",
            json!({
                "collectionId": collection_id,
                "serverId": server_id,
                "code": code,
                "timeoutMs": timeout_ms,
                "maxOutputChars": max_output_chars,
                "background": background,
            }),
            rpc_timeout,
        )
    }

    pub fn jupyter_job_status_sync(&self, job_id: &str) -> Result<Value, String> {
        self.call_blocking(
            "jupyter/jobStatus",
            json!({ "jobId": job_id }),
            std::time::Duration::from_secs(15),
        )
    }

    pub fn interrupt_jupyter_sync(
        &self,
        collection_id: &str,
        server_id: &str,
    ) -> Result<Value, String> {
        self.call_blocking(
            "jupyter/interrupt",
            json!({
                "collectionId": collection_id,
                "serverId": server_id,
            }),
            std::time::Duration::from_secs(20),
        )
    }

    pub fn restart_jupyter_sync(
        &self,
        collection_id: &str,
        server_id: &str,
    ) -> Result<Value, String> {
        self.call_blocking(
            "jupyter/restart",
            json!({
                "collectionId": collection_id,
                "serverId": server_id,
            }),
            std::time::Duration::from_secs(30),
        )
    }

    pub fn jupyter_fs_list_sync(
        &self,
        collection_id: &str,
        server_id: &str,
        remote_path: &str,
    ) -> Result<Value, String> {
        self.call_blocking(
            "jupyter/fsList",
            json!({
                "collectionId": collection_id,
                "serverId": server_id,
                "path": remote_path,
            }),
            std::time::Duration::from_secs(30),
        )
    }

    pub fn jupyter_fs_read_sync(
        &self,
        collection_id: &str,
        server_id: &str,
        remote_path: &str,
        format: &str,
    ) -> Result<Value, String> {
        self.call_blocking(
            "jupyter/fsRead",
            json!({
                "collectionId": collection_id,
                "serverId": server_id,
                "path": remote_path,
                "format": format,
            }),
            std::time::Duration::from_secs(60),
        )
    }

    pub fn jupyter_fs_write_sync(
        &self,
        collection_id: &str,
        server_id: &str,
        remote_path: &str,
        content: &str,
        format: &str,
    ) -> Result<Value, String> {
        self.call_blocking(
            "jupyter/fsWrite",
            json!({
                "collectionId": collection_id,
                "serverId": server_id,
                "path": remote_path,
                "content": content,
                "format": format,
            }),
            std::time::Duration::from_secs(60),
        )
    }

    pub fn jupyter_fs_delete_sync(
        &self,
        collection_id: &str,
        server_id: &str,
        remote_path: &str,
    ) -> Result<Value, String> {
        self.call_blocking(
            "jupyter/fsDelete",
            json!({
                "collectionId": collection_id,
                "serverId": server_id,
                "path": remote_path,
            }),
            std::time::Duration::from_secs(30),
        )
    }
}

fn ext_host_state_dir() -> PathBuf {
    #[cfg(windows)]
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        return PathBuf::from(local)
            .join("Velum Code GPUI")
            .join("ext-host");
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("velum-code-gpui")
            .join("ext-host");
    }
    std::env::temp_dir().join("velum-code-gpui-ext-host")
}

pub fn resolve_node_binary() -> Option<String> {
    #[cfg(windows)]
    {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            let managed = PathBuf::from(&local)
                .join("Velum Code GPUI")
                .join("tools")
                .join("node")
                .join("node.exe");
            if managed.is_file() {
                return Some(managed.display().to_string());
            }
            let user_node = PathBuf::from(&local)
                .join("Programs")
                .join("nodejs")
                .join("node.exe");
            if user_node.is_file() {
                return Some(user_node.display().to_string());
            }
        }
        let prog = Path::new(r"C:\Program Files\nodejs\node.exe");
        if prog.is_file() {
            return Some(prog.display().to_string());
        }
    }
    let mut cmd = Command::new("node");
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd.status()
        .ok()
        .filter(|s| s.success())
        .map(|_| "node".to_owned())
}

pub(crate) fn parse_host_event(
    method: &str,
    id: Option<u64>,
    params: Option<&Value>,
) -> Option<ExtHostEvent> {
    let p = params?;
    match method {
        "ui/quickPick" => {
            let id = id?;
            let title = p
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let placeholder = p
                .get("placeholder")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let can_pick_many = p
                .get("canPickMany")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let items: Vec<QuickPickItemData> = p
                .get("items")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
            Some(ExtHostEvent::QuickPickRequest {
                id,
                title,
                placeholder,
                can_pick_many,
                items,
            })
        }
        "ui/inputBox" => {
            let id = id?;
            Some(ExtHostEvent::InputBoxRequest {
                id,
                title: p
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                prompt: p
                    .get("prompt")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                placeholder: p
                    .get("placeholder")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                value: p
                    .get("value")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                password: p.get("password").and_then(Value::as_bool).unwrap_or(false),
            })
        }
        "ui/message" => {
            let id = id?;
            let actions = p
                .get("actions")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            Some(ExtHostEvent::MessageRequest {
                id,
                level: p
                    .get("level")
                    .and_then(Value::as_str)
                    .unwrap_or("info")
                    .to_owned(),
                message: p
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                detail: p
                    .get("detail")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                actions,
            })
        }
        "ui/openExternal" => {
            let id = id?;
            let url = p.get("url")?.as_str()?.to_owned();
            Some(ExtHostEvent::OpenExternal { id, url })
        }
        "ui/progress" => Some(ExtHostEvent::Progress {
            title: p
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            active: p.get("active").and_then(Value::as_bool).unwrap_or(false),
        }),
        "ui/statusBarUpdate" => {
            let items: Vec<ExtStatusBarItem> = p
                .get("items")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
            Some(ExtHostEvent::StatusBarUpdate(items))
        }
        "jupyter/cellEvent" => {
            let cell_id = p.get("cellId")?.as_str()?.to_owned();
            let ev = p.get("event")?;
            let kind = ev.get("kind")?.as_str()?;
            let event = match kind {
                "execution_count" => CellExecutionEvent::ExecutionCount(ev.get("count")?.as_u64()?),
                "output" => {
                    let output: NotebookOutput =
                        serde_json::from_value(ev.get("output")?.clone()).ok()?;
                    CellExecutionEvent::Output(output)
                }
                "finished" => CellExecutionEvent::Finished {
                    ok: ev.get("ok").and_then(Value::as_bool).unwrap_or(true),
                    error: ev.get("error").and_then(Value::as_str).map(str::to_owned),
                },
                _ => return None,
            };
            Some(ExtHostEvent::JupyterCellEvent { cell_id, event })
        }
        "ext/commandsChanged" => {
            let cmds = p
                .get("commands")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            Some(ExtHostEvent::CommandsChanged(cmds))
        }
        "host/log" => Some(ExtHostEvent::Log {
            level: p
                .get("level")
                .and_then(Value::as_str)
                .unwrap_or("info")
                .to_owned(),
            channel: p
                .get("channel")
                .and_then(Value::as_str)
                .unwrap_or("ext-host")
                .to_owned(),
            message: p
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        }),
        _ => None,
    }
}

fn write_json_line(stdin: &Arc<Mutex<ChildStdin>>, value: &Value) -> Result<(), String> {
    let mut line =
        serde_json::to_string(value).map_err(|e| format!("Failed to encode RPC message: {e}"))?;
    line.push('\n');
    let mut guard = stdin
        .lock()
        .map_err(|_| "Extension host stdin lock poisoned".to_owned())?;
    guard
        .write_all(line.as_bytes())
        .and_then(|()| guard.flush())
        .map_err(|e| format!("Failed to write to extension host: {e}"))
}

#[cfg(windows)]
fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

#[cfg(windows)]
fn hex_decode(hex: &str) -> Result<Vec<u8>, String> {
    let (pairs, rem) = hex.as_bytes().as_chunks::<2>();
    if !rem.is_empty() {
        return Err("Invalid hex length".to_owned());
    }
    let mut out = Vec::with_capacity(pairs.len());
    for &[hi_b, lo_b] in pairs {
        let hi = (hi_b as char)
            .to_digit(16)
            .ok_or_else(|| "Invalid hex character".to_owned())?;
        let lo = (lo_b as char)
            .to_digit(16)
            .ok_or_else(|| "Invalid hex character".to_owned())?;
        out.push(((hi << 4) | lo) as u8);
    }
    Ok(out)
}

#[cfg(windows)]
mod dpapi {
    use std::ffi::c_void;
    use std::ptr;

    #[repr(C)]
    struct DataBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;

    #[link(name = "crypt32")]
    extern "system" {
        fn CryptProtectData(
            p_data_in: *const DataBlob,
            sz_data_descr: *const u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut c_void,
            p_prompt_struct: *mut c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;

        fn CryptUnprotectData(
            p_data_in: *const DataBlob,
            ppsz_data_descr: *mut *mut u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut c_void,
            p_prompt_struct: *mut c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
    }

    pub fn protect(plain: &[u8]) -> Result<Vec<u8>, String> {
        let len = u32::try_from(plain.len()).map_err(|_| "Secret too large".to_owned())?;
        let input = DataBlob {
            cb_data: len,
            pb_data: plain.as_ptr() as *mut u8,
        };
        let mut output = DataBlob {
            cb_data: 0,
            pb_data: ptr::null_mut(),
        };
        let ok = unsafe {
            CryptProtectData(
                &input,
                ptr::null(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 || output.pb_data.is_null() {
            return Err("DPAPI CryptProtectData failed".to_owned());
        }
        let result =
            unsafe { std::slice::from_raw_parts(output.pb_data, output.cb_data as usize).to_vec() };
        unsafe { LocalFree(output.pb_data as *mut c_void) };
        Ok(result)
    }

    pub fn unprotect(cipher: &[u8]) -> Result<Vec<u8>, String> {
        let len = u32::try_from(cipher.len()).map_err(|_| "Ciphertext too large".to_owned())?;
        let input = DataBlob {
            cb_data: len,
            pb_data: cipher.as_ptr() as *mut u8,
        };
        let mut output = DataBlob {
            cb_data: 0,
            pb_data: ptr::null_mut(),
        };
        let ok = unsafe {
            CryptUnprotectData(
                &input,
                ptr::null_mut(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 || output.pb_data.is_null() {
            return Err("DPAPI CryptUnprotectData failed".to_owned());
        }
        let result =
            unsafe { std::slice::from_raw_parts(output.pb_data, output.cb_data as usize).to_vec() };
        unsafe { LocalFree(output.pb_data as *mut c_void) };
        Ok(result)
    }
}

pub(crate) fn protect_secret(plaintext: &str) -> Result<String, String> {
    #[cfg(windows)]
    {
        if plaintext.is_empty() {
            return Ok("dpapi:".to_owned());
        }
        let protected = dpapi::protect(plaintext.as_bytes())?;
        Ok(format!("dpapi:{}", hex_encode(&protected)))
    }
    #[cfg(not(windows))]
    {
        let _ = plaintext;
        Err("OS DPAPI unavailable on this platform".to_owned())
    }
}

pub(crate) fn unprotect_secret(ciphertext: &str) -> Result<String, String> {
    #[cfg(windows)]
    {
        let Some(hex) = ciphertext.strip_prefix("dpapi:") else {
            return Err("Unsupported secret encoding".to_owned());
        };
        if hex.is_empty() {
            return Ok(String::new());
        }
        let raw = hex_decode(hex)?;
        let plain = dpapi::unprotect(&raw)?;
        String::from_utf8(plain).map_err(|e| format!("Invalid UTF-8 in secret: {e}"))
    }
    #[cfg(not(windows))]
    {
        let _ = ciphertext;
        Err("OS DPAPI unavailable on this platform".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{parse_host_event, resolve_node_binary, ExtHostEvent, ExtHostManager, HOST_SCRIPT};
    use crate::jupyter::{CellExecutionEvent, NotebookOutput};

    #[test]
    fn embedded_host_script_contains_jupyter_and_vscode_shims() {
        assert!(HOST_SCRIPT.contains("ms-toolsai.jupyter"));
        assert!(HOST_SCRIPT.contains("createJupyterServerCollection"));
        assert!(HOST_SCRIPT.contains("registerAuthenticationProvider"));
    }

    #[test]
    fn parses_quickpick_statusbar_and_cell_events() {
        let qp = parse_host_event(
            "ui/quickPick",
            Some(7),
            Some(&json!({
                "title": "Select Colab GPU",
                "placeholder": "Choose accelerator",
                "items": [{ "index": 0, "label": "A100 GPU", "description": "80 GB VRAM" }]
            })),
        );
        match qp {
            Some(ExtHostEvent::QuickPickRequest {
                id, title, items, ..
            }) => {
                assert_eq!(id, 7);
                assert_eq!(title, "Select Colab GPU");
                assert_eq!(items.len(), 1);
                assert_eq!(items[0].label, "A100 GPU");
            }
            other => panic!("unexpected quickPick event: {other:?}"),
        }

        let sb = parse_host_event(
            "ui/statusBarUpdate",
            None,
            Some(&json!({
                "items": [{
                    "text": "1,984.5 CU",
                    "tooltip": "Colab Compute Units"
                }]
            })),
        );
        match sb {
            Some(ExtHostEvent::StatusBarUpdate(items)) => {
                assert_eq!(items.len(), 1);
                assert_eq!(items[0].text, "1,984.5 CU");
            }
            other => panic!("unexpected statusBar event: {other:?}"),
        }

        let cell = parse_host_event(
            "jupyter/cellEvent",
            None,
            Some(&json!({
                "cellId": "cell-1",
                "event": {
                    "kind": "output",
                    "output": { "kind": "stream", "name": "stdout", "text": "GPU ready\n" }
                }
            })),
        );
        match cell {
            Some(ExtHostEvent::JupyterCellEvent {
                cell_id,
                event: CellExecutionEvent::Output(NotebookOutput::Stream { name, text }),
            }) => {
                assert_eq!(cell_id, "cell-1");
                assert_eq!(name, "stdout");
                assert_eq!(text, "GPU ready\n");
            }
            other => panic!("unexpected cell event: {other:?}"),
        }
    }

    #[test]
    fn node_sidecar_runs_jupyter_shim_end_to_end() {
        if resolve_node_binary().is_none() {
            return;
        }
        let tmp = std::env::temp_dir().join(format!("velum-ext-host-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).expect("create temp ext dir");
        std::fs::write(
            tmp.join("package.json"),
            r#"{"name":"mock-colab","publisher":"Google","version":"0.1.0","main":"./index.js"}"#,
        )
        .expect("write package.json");
        std::fs::write(
            tmp.join("index.js"),
            r#"
const vscode = require('vscode');
async function activate(context) {
  const jupyterExt = vscode.extensions.getExtension('ms-toolsai.jupyter');
  if (!jupyterExt) throw new Error('ms-toolsai.jupyter missing');
  const api = await jupyterExt.activate();
  const col = api.createJupyterServerCollection('colab', 'Colab', {
    provideJupyterServers: async () => [{ id: 'srv-1', label: 'Colab T4 GPU' }],
    resolveJupyterServer: async (s) => s,
  });
  col.commandProvider = {
    provideCommands: async () => [{ label: 'New Colab Server', description: 'Connect GPU' }],
    handleCommand: async () => ({ id: 'srv-2', label: 'Colab A100 GPU' }),
  };
  context.subscriptions.push(col);
}
module.exports = { activate };
"#,
        )
        .expect("write index.js");

        let (mgr, _rx) = ExtHostManager::new(tmp.clone());
        let act_rx = mgr.activate_extension(
            "Google.mock-colab".to_owned(),
            tmp.display().to_string(),
            Some("./index.js".to_owned()),
        );
        let act = futures::executor::block_on(act_rx)
            .expect("activate channel")
            .expect("activate mock colab");
        assert_eq!(act.get("active").and_then(|v| v.as_bool()), Some(true));

        let listing = futures::executor::block_on(mgr.list_jupyter())
            .expect("list channel")
            .expect("list jupyter");
        assert_eq!(listing.servers.len(), 1);
        assert_eq!(listing.servers[0].label, "Colab T4 GPU");
        assert_eq!(listing.commands.len(), 1);
        assert_eq!(listing.commands[0].clean_label, "New Colab Server");

        let cmd_rx = mgr.run_jupyter_command("colab".to_owned(), "New Colab Server".to_owned());
        let created = futures::executor::block_on(cmd_rx)
            .expect("run command channel")
            .expect("run command")
            .expect("created server");
        assert_eq!(created.label, "Colab A100 GPU");

        let traversal_rx = mgr.activate_extension(
            "Evil.traversal".to_owned(),
            tmp.display().to_string(),
            Some("../../outside.js".to_owned()),
        );
        let traversal_res = futures::executor::block_on(traversal_rx).expect("traversal channel");
        assert!(traversal_res.is_err());

        drop(mgr);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn node_sidecar_runs_colab_mcp_exec_autopick_and_contents_end_to_end() {
        if resolve_node_binary().is_none() {
            return;
        }
        let tmp = std::env::temp_dir().join(format!("velum-ext-host-mcp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).expect("create temp ext dir");
        std::fs::write(
            tmp.join("package.json"),
            r#"{"name":"mock-colab-mcp","publisher":"Google","version":"0.9.7","main":"./index.js"}"#,
        )
        .expect("write package.json");
        std::fs::write(
            tmp.join("index.js"),
            r#"
const vscode = require('vscode');
const files = new Map();
let kernelOps = [];

class MockWebSocket {
  constructor(url) {
    this.url = url;
    this._handlers = {};
    setTimeout(() => this._emit('open'), 10);
  }
  on(evt, fn) {
    (this._handlers[evt] ||= []).push(fn);
  }
  _emit(evt, data) {
    for (const fn of this._handlers[evt] || []) fn(data);
  }
  send(raw) {
    const req = JSON.parse(raw);
    const parent = { msg_id: req.header.msg_id };
    const code = req.content.code || '';
    const push = (msgType, content) =>
      this._emit('message', JSON.stringify({ parent_header: parent, msg_type: msgType, content }));
    setTimeout(() => {
      push('status', { execution_state: 'busy' });
      push('execute_input', { execution_count: 7 });
      push('stream', { name: 'stdout', text: `RAN:${code.trim()}\n` });
      push('display_data', { data: { 'text/plain': 'Plot<1>', 'image/png': 'iVBORw0KGgo=' } });
      push('status', { execution_state: 'idle' });
    }, 15);
  }
  close() {}
}

async function mockFetch(url, opts = {}) {
  const method = (opts.method || 'GET').toUpperCase();
  if (url.endsWith('/api/kernels') && method === 'POST') {
    return { ok: true, status: 200, json: async () => ({ id: 'k-mock-1' }), text: async () => '' };
  }
  if (url.endsWith('/interrupt') || url.endsWith('/restart')) {
    kernelOps.push(url.split('/').pop());
    return { ok: true, status: 200, json: async () => ({}), text: async () => '' };
  }
  const idx = url.indexOf('/api/contents/');
  if (idx >= 0) {
    const rel = decodeURIComponent(url.slice(idx + '/api/contents/'.length).split('?')[0]);
    if (method === 'PUT') {
      const body = JSON.parse(opts.body || '{}');
      if (body.type === 'file') {
        files.set(rel, { path: rel, type: 'file', format: body.format, content: body.content, size: body.content.length });
      }
      return { ok: true, status: 200, json: async () => ({ path: rel, size: (body.content || '').length }), text: async () => '' };
    }
    if (method === 'GET') {
      if (!rel) {
        const entries = Array.from(files.values()).map((f) => ({ name: f.path, path: f.path, type: 'file', size: f.size }));
        return { ok: true, status: 200, json: async () => ({ path: '', type: 'directory', content: entries }), text: async () => '' };
      }
      if (files.has(rel)) {
        return { ok: true, status: 200, json: async () => files.get(rel), text: async () => '' };
      }
      return { ok: false, status: 404, text: async () => 'Not Found' };
    }
    if (method === 'DELETE') {
      files.delete(rel);
      return { ok: true, status: 204, json: async () => ({}), text: async () => '' };
    }
  }
  return { ok: false, status: 404, text: async () => 'Unhandled mock url: ' + url };
}

async function activate(context) {
  const sb = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Right, 100);
  sb.text = '128.5 CU';
  sb.tooltip = 'Colab Compute Units';
  sb.show();

  const api = await vscode.extensions.getExtension('ms-toolsai.jupyter').activate();
  const servers = [{
    id: 'srv-t4',
    label: 'Colab T4 GPU',
    connectionInformation: {
      baseUrl: vscode.Uri.parse('https://mock-colab.local'),
      token: 'tok-123',
      fetch: mockFetch,
      WebSocket: MockWebSocket,
    },
  }];
  const col = api.createJupyterServerCollection('colab', 'Colab', {
    provideJupyterServers: async () => servers,
    resolveJupyterServer: async (s) => s,
  });
  col.commandProvider = {
    provideCommands: async () => [{ label: 'New Colab Server', description: 'Provision runtime' }],
    handleCommand: async () => {
      const variant = await vscode.window.showQuickPick(['CPU', 'GPU', 'TPU']);
      const gpu = await vscode.window.showQuickPick(['T4', 'L4', 'A100']);
      const alias = await vscode.window.showInputBox({ value: 'default-alias' });
      const created = {
        id: `srv-${String(gpu).toLowerCase()}`,
        label: `Colab ${variant} ${gpu} (${alias})`,
        connectionInformation: servers[0].connectionInformation,
      };
      servers.push(created);
      return created;
    },
  };
  context.subscriptions.push(col, sb);
}
module.exports = { activate };
"#,
        )
        .expect("write index.js");

        let (mgr, _rx) = ExtHostManager::new(tmp.clone());
        mgr.activate_extension_sync(
            "Google.mock-colab-mcp",
            &tmp.display().to_string(),
            Some("./index.js"),
        )
        .expect("activate mock colab mcp");

        // 1. Status includes servers and CCU status bar.
        let status = mgr.colab_status_sync().expect("colab status");
        assert_eq!(status["servers"].as_array().unwrap().len(), 1);
        assert_eq!(status["statusBar"][0]["text"], "128.5 CU");

        // 2. Auto-pick handles multi-step QuickPick + InputBox without blocking UI.
        let created = mgr
            .run_jupyter_command_sync(
                "colab",
                "New Colab Server",
                &[
                    json!({ "kind": "quickPick", "match": "GPU" }),
                    json!({ "kind": "quickPick", "match": "A100" }),
                    json!({ "kind": "inputBox", "value": "train-run" }),
                ],
                std::time::Duration::from_secs(10),
            )
            .expect("run command with autopick")
            .expect("created server");
        assert_eq!(created.label, "Colab GPU A100 (train-run)");

        // 3. Synchronous execution returns stdout + PNG image.
        let exec = mgr
            .execute_jupyter_sync("colab", "srv-t4", "print('hello')", 10_000, 8192, false)
            .expect("execute sync");
        assert_eq!(exec["ok"], true);
        assert_eq!(exec["execution_count"], 7);
        assert_eq!(exec["stdout"], "RAN:print('hello')\n");
        assert_eq!(exec["images"][0], "iVBORw0KGgo=");

        // 4. Background execution can be polled to completion.
        let bg = mgr
            .execute_jupyter_sync("colab", "srv-t4", "train()", 10_000, 8192, true)
            .expect("execute background");
        let job_id = bg["job_id"].as_str().expect("job_id");
        std::thread::sleep(std::time::Duration::from_millis(80));
        let polled = mgr.jupyter_job_status_sync(job_id).expect("poll job");
        assert_eq!(polled["status"], "completed");
        assert_eq!(polled["stdout"], "RAN:train()\n");

        // 5. Remote Contents API write -> list -> read -> delete.
        mgr.jupyter_fs_write_sync("colab", "srv-t4", "hello.txt", "aGVsbG8=", "base64")
            .expect("fs write");
        let listed = mgr
            .jupyter_fs_list_sync("colab", "srv-t4", "")
            .expect("fs list");
        assert_eq!(listed["entries"][0]["path"], "hello.txt");
        let read = mgr
            .jupyter_fs_read_sync("colab", "srv-t4", "hello.txt", "base64")
            .expect("fs read");
        assert_eq!(read["content"], "aGVsbG8=");
        mgr.jupyter_fs_delete_sync("colab", "srv-t4", "hello.txt")
            .expect("fs delete");

        // 6. Kernel lifecycle ops succeed.
        mgr.interrupt_jupyter_sync("colab", "srv-t4")
            .expect("interrupt");
        mgr.restart_jupyter_sync("colab", "srv-t4")
            .expect("restart");

        drop(mgr);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[cfg(windows)]
    #[test]
    fn dpapi_secret_round_trip_protects_tokens() {
        let token = "ya29.mock-colab-oauth-token-12345";
        let protected = super::protect_secret(token).expect("protect secret");
        assert!(protected.starts_with("dpapi:"));
        assert!(!protected.contains(token));
        let restored = super::unprotect_secret(&protected).expect("unprotect secret");
        assert_eq!(restored, token);

        let empty = super::protect_secret("").expect("protect empty");
        assert_eq!(
            super::unprotect_secret(&empty).expect("unprotect empty"),
            ""
        );
    }
}
