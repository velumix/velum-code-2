//! Codex CLI [`AgentProvider`] & [`AgentSession`] adapter.
//!
//! Spawns `codex app-server --listen stdio://` inside a supervised child process
//! (`kill_on_drop(true)`), frames stdout with [`LinesCodec`], drains stderr into
//! a bounded diagnostic ring buffer, correlates JSON-RPC approval requests by
//! [`ToolCallId`], and supports injectable transports for deterministic fixture
//! testing.

pub mod protocol;

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_core::{
    AgentEvent, AgentEventStream, AgentProvider, AgentSession, ApprovalDecision,
    ProviderCapabilities, ProviderError, ProviderErrorCode, ProviderKind, SessionConfig, SessionId,
    StopReason, ToolCallId, TurnId, UserPrompt,
};
use async_trait::async_trait;
use futures::StreamExt;
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot, watch, Mutex as AsyncMutex};
use tokio_util::codec::{FramedRead, LinesCodec};

use crate::protocol::{CodexProtocolParser, PendingCodexApproval};

const MAX_STDERR_LINES: usize = 64;
const MAX_LINE_BYTES: usize = 4 * 1024 * 1024;

/// Type-erased bidirectional byte transport for a Codex app-server connection.
pub struct CodexTransport {
    pub reader: Box<dyn AsyncRead + Unpin + Send + 'static>,
    pub writer: Box<dyn AsyncWrite + Unpin + Send + 'static>,
    pub stderr: Option<Box<dyn AsyncRead + Unpin + Send + 'static>>,
    pub child: Option<Child>,
}

/// Factory creating a [`CodexTransport`] per session (default: spawns `codex app-server`).
#[async_trait]
pub trait CodexTransportFactory: Send + Sync + 'static {
    async fn health_check(&self) -> Result<(), ProviderError>;
    async fn spawn(&self, config: &SessionConfig) -> Result<CodexTransport, ProviderError>;
}

/// Configuration for [`CodexCliProvider`].
#[derive(Debug, Clone, Default)]
pub struct CodexConfig {
    /// Optional explicit path to `codex` binary; auto-discovered when `None`.
    pub binary_path: Option<PathBuf>,
    /// Extra CLI arguments appended before `app-server`.
    pub extra_args: Vec<String>,
    /// Timeout for `initialize` / `thread/start` handshake RPCs.
    pub handshake_timeout: Option<Duration>,
}

struct ProcessTransportFactory {
    config: CodexConfig,
}

impl ProcessTransportFactory {
    fn resolve_binary(&self) -> Option<PathBuf> {
        if let Some(path) = self.config.binary_path.as_ref().filter(|p| p.is_file()) {
            return Some(path.clone());
        }
        if let Some(explicit) = std::env::var_os("CODEX_CLI_PATH") {
            let p = PathBuf::from(explicit);
            if p.is_file() {
                return Some(p);
            }
        }
        #[cfg(windows)]
        if let Ok(entries) = std::fs::read_dir(r"C:\Program Files\WindowsApps") {
            let mut store_bins: Vec<PathBuf> = entries
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with("OpenAI.Codex_"))
                .map(|e| e.path().join("app/resources/codex.exe"))
                .filter(|p| p.is_file())
                .collect();
            store_bins.sort();
            if let Some(newest) = store_bins.pop() {
                return Some(newest);
            }
        }
        let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).collect())
            .unwrap_or_default();
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            dirs.push(PathBuf::from(local).join("Programs/OpenAI/Codex/bin"));
        }
        let exts: &[&str] = if cfg!(windows) {
            &[".exe", ".cmd", ".bat", ""]
        } else {
            &[""]
        };
        for dir in dirs {
            for ext in exts {
                let candidate = dir.join(format!("codex{ext}"));
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        None
    }
}

#[async_trait]
impl CodexTransportFactory for ProcessTransportFactory {
    async fn health_check(&self) -> Result<(), ProviderError> {
        let bin = self.resolve_binary().ok_or_else(|| {
            ProviderError::process_exited("Codex CLI (`codex`) was not found on PATH or WindowsApps.")
                .with_provider(ProviderKind::CodexCli)
        })?;
        let mut cmd = Command::new(&bin);
        cmd.arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let out = tokio::time::timeout(Duration::from_secs(10), cmd.output())
            .await
            .map_err(|_| {
                ProviderError::timeout("Codex CLI `--version` check timed out.")
                    .with_provider(ProviderKind::CodexCli)
            })?
            .map_err(|e| {
                ProviderError::process_exited(format!("Could not run Codex CLI: {e}"))
                    .with_provider(ProviderKind::CodexCli)
            })?;
        if !out.status.success() {
            return Err(ProviderError::process_exited(format!(
                "Codex CLI exited with status {}",
                out.status
            ))
            .with_provider(ProviderKind::CodexCli));
        }
        Ok(())
    }

    async fn spawn(&self, config: &SessionConfig) -> Result<CodexTransport, ProviderError> {
        let bin = self.resolve_binary().ok_or_else(|| {
            ProviderError::process_exited("Codex CLI (`codex`) was not found.")
                .with_provider(ProviderKind::CodexCli)
        })?;
        let mut cmd = Command::new(&bin);
        cmd.args(&self.config.extra_args)
            .args(["app-server", "--listen", "stdio://"])
            .current_dir(&config.workspace_root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for (k, v) in &config.env_overrides {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().map_err(|e| {
            ProviderError::process_exited(format!("Failed to spawn Codex app-server: {e}"))
                .with_provider(ProviderKind::CodexCli)
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            ProviderError::transport("Codex stdout pipe unavailable", false)
                .with_provider(ProviderKind::CodexCli)
        })?;
        let stdin = child.stdin.take().ok_or_else(|| {
            ProviderError::transport("Codex stdin pipe unavailable", false)
                .with_provider(ProviderKind::CodexCli)
        })?;
        let stderr = child.stderr.take();
        Ok(CodexTransport {
            reader: Box::new(stdout),
            writer: Box::new(stdin),
            stderr: stderr.map(|s| Box::new(s) as Box<dyn AsyncRead + Unpin + Send + 'static>),
            child: Some(child),
        })
    }
}

/// [`AgentProvider`] implementation backed by Codex CLI's `app-server` JSON-RPC protocol.
pub struct CodexCliProvider {
    factory: Arc<dyn CodexTransportFactory>,
    handshake_timeout: Duration,
}

impl CodexCliProvider {
    pub fn new(config: CodexConfig) -> Self {
        let handshake_timeout = config.handshake_timeout.unwrap_or(Duration::from_secs(15));
        Self {
            factory: Arc::new(ProcessTransportFactory { config }),
            handshake_timeout,
        }
    }

    /// Creates a provider backed by a custom [`CodexTransportFactory`] (for
    /// recorded JSONL fixture harnesses and integration tests).
    pub fn with_transport_factory(factory: Arc<dyn CodexTransportFactory>) -> Self {
        Self {
            factory,
            handshake_timeout: Duration::from_secs(5),
        }
    }
}

impl Default for CodexCliProvider {
    fn default() -> Self {
        Self::new(CodexConfig::default())
    }
}

#[async_trait]
impl AgentProvider for CodexCliProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::CodexCli
    }

    fn display_name(&self) -> &str {
        "Codex CLI"
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities::full()
    }

    async fn health_check(&self) -> Result<(), ProviderError> {
        self.factory.health_check().await
    }

    async fn open_session(
        &self,
        config: SessionConfig,
        resume_id: Option<SessionId>,
    ) -> Result<Box<dyn AgentSession>, ProviderError> {
        let transport = self.factory.spawn(&config).await?;
        let session = CodexSession::connect(transport, config, resume_id, self.handshake_timeout).await?;
        Ok(Box::new(session))
    }
}

struct ActiveTurn {
    turn_id: TurnId,
    events_tx: mpsc::Sender<Result<AgentEvent, ProviderError>>,
    cancel_tx: watch::Sender<bool>,
}

struct CodexSession {
    session_id: SessionId,
    config: SessionConfig,
    writer: Arc<AsyncMutex<Box<dyn AsyncWrite + Unpin + Send + 'static>>>,
    next_rpc_id: AtomicU64,
    pending_rpc: Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, ProviderError>>>>>,
    pending_approvals: Arc<Mutex<HashMap<ToolCallId, PendingCodexApproval>>>,
    active_turn: Arc<Mutex<Option<ActiveTurn>>>,
    stderr_ring: Arc<Mutex<VecDeque<String>>>,
    closed: Arc<AtomicBool>,
    child: Arc<AsyncMutex<Option<Child>>>,
    reader_task: Arc<AsyncMutex<Option<tokio::task::JoinHandle<()>>>>,
}

impl CodexSession {
    async fn connect(
        transport: CodexTransport,
        config: SessionConfig,
        resume_id: Option<SessionId>,
        timeout: Duration,
    ) -> Result<Self, ProviderError> {
        let writer = Arc::new(AsyncMutex::new(transport.writer));
        let pending_rpc: Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, ProviderError>>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let pending_approvals: Arc<Mutex<HashMap<ToolCallId, PendingCodexApproval>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let active_turn: Arc<Mutex<Option<ActiveTurn>>> = Arc::new(Mutex::new(None));
        let stderr_ring: Arc<Mutex<VecDeque<String>>> =
            Arc::new(Mutex::new(VecDeque::with_capacity(MAX_STDERR_LINES)));
        let closed = Arc::new(AtomicBool::new(false));

        let stderr_handle = transport.stderr.map(|stderr| {
            let ring = stderr_ring.clone();
            tokio::spawn(async move {
                let mut lines = FramedRead::new(stderr, LinesCodec::new_with_max_length(64 * 1024));
                while let Some(Ok(line)) = lines.next().await {
                    let mut guard = ring.lock().unwrap_or_else(|p| p.into_inner());
                    if guard.len() >= MAX_STDERR_LINES {
                        guard.pop_front();
                    }
                    guard.push_back(line);
                }
            })
        });

        let reader_handle = {
            let pending_rpc = pending_rpc.clone();
            let pending_approvals = pending_approvals.clone();
            let active_turn = active_turn.clone();
            let stderr_ring = stderr_ring.clone();
            let closed = closed.clone();
            tokio::spawn(async move {
                let mut framed = FramedRead::new(
                    transport.reader,
                    LinesCodec::new_with_max_length(MAX_LINE_BYTES),
                );
                let mut parser = CodexProtocolParser::new();

                while let Some(frame) = framed.next().await {
                    let line = match frame {
                        Ok(line) => line,
                        Err(err) => {
                            let msg = format!("Codex stream framing error: {err}");
                            notify_stream_failure(&active_turn, &stderr_ring, msg);
                            break;
                        }
                    };
                    if line.trim().is_empty() {
                        continue;
                    }
                    let Ok(value) = serde_json::from_str::<Value>(&line) else {
                        tracing::debug!(line = %line, "ignoring non-JSON Codex stdout line");
                        continue;
                    };

                    // 1. JSON-RPC response to our outgoing request (`id` without `method`)
                    if value.get("method").is_none() {
                        if let Some(id) = value["id"].as_u64() {
                            if let Some(tx) = pending_rpc
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .remove(&id)
                            {
                                let res = if let Some(err) = value.get("error") {
                                    let msg = err["message"]
                                        .as_str()
                                        .unwrap_or("Codex RPC error")
                                        .to_owned();
                                    Err(ProviderError::protocol_mismatch(msg)
                                        .with_provider(ProviderKind::CodexCli))
                                } else {
                                    Ok(value["result"].clone())
                                };
                                let _ = tx.send(res);
                            }
                        }
                        continue;
                    }

                    // 2. Server-initiated JSON-RPC request (`id` + `method`) — e.g. tool approval
                    if value.get("id").is_some() {
                        if let Some(approval) = parser.parse_approval_request(&value) {
                            let call_id = approval.call_id.clone();
                            let tool_name = approval.tool_name.clone();
                            let arguments = approval.arguments.clone();
                            let preview_diff = approval.preview_diff.clone();
                            pending_approvals
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .insert(call_id.clone(), approval);
                            let active_info = active_turn
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .as_ref()
                                .map(|t| (t.turn_id.clone(), t.events_tx.clone()));
                            if let Some((turn_id, tx)) = active_info {
                                let _ = tx
                                    .send(Ok(AgentEvent::ToolCallRequested {
                                        turn_id,
                                        call_id,
                                        tool_name,
                                        arguments,
                                        requires_approval: true,
                                        preview_diff,
                                    }))
                                    .await;
                            }
                        }
                        continue;
                    }

                    // 3. Server notification (`method` without `id`)
                    let active_info = active_turn
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .as_ref()
                        .map(|t| (t.turn_id.clone(), t.events_tx.clone()));
                    if let Some((turn_id, tx)) = active_info {
                        let events = parser.parse_notification(&turn_id, &value);
                        let mut finished = false;
                        for ev in events {
                            if matches!(ev, AgentEvent::TurnCompleted { .. }) {
                                finished = true;
                            }
                            let _ = tx.send(Ok(ev)).await;
                        }
                        if finished {
                            *active_turn.lock().unwrap_or_else(|p| p.into_inner()) = None;
                        }
                    }
                }

                // EOF reached: allow stderr drainer a brief window to flush final
                // panic/exit diagnostics before failing pending RPCs or active turn.
                if let Some(handle) = stderr_handle {
                    let _ = tokio::time::timeout(Duration::from_millis(100), handle).await;
                }
                let diag = format_stderr_tail(&stderr_ring);
                let exit_err = ProviderError::process_exited("Codex process exited unexpectedly.")
                    .with_provider(ProviderKind::CodexCli)
                    .with_detail(diag.clone());
                let waiters: Vec<_> = pending_rpc
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .drain()
                    .map(|(_, tx)| tx)
                    .collect();
                for tx in waiters {
                    let _ = tx.send(Err(exit_err.clone()));
                }
                if !closed.load(Ordering::SeqCst) {
                    let turn = active_turn.lock().unwrap_or_else(|p| p.into_inner()).take();
                    if let Some(turn) = turn {
                        let _ = turn.events_tx.send(Err(exit_err)).await;
                    }
                }
            })
        };

        let session = Self {
            session_id: SessionId::generate(),
            config: config.clone(),
            writer,
            next_rpc_id: AtomicU64::new(1),
            pending_rpc,
            pending_approvals,
            active_turn,
            stderr_ring,
            closed,
            child: Arc::new(AsyncMutex::new(transport.child)),
            reader_task: Arc::new(AsyncMutex::new(Some(reader_handle))),
        };

        // Handshake: initialize -> initialized -> thread/start (or thread/resume)
        let _ = session
            .rpc_call(
                "initialize",
                json!({
                    "clientInfo": {
                        "name": "agent_core",
                        "title": "Velum AgentCore",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
                timeout,
            )
            .await?;
        session
            .send_frame(&json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }))
            .await?;

        let workspace_str = normalize_workspace(&config.workspace_root);
        let mut open_params = json!({
            "cwd": workspace_str,
            "approvalPolicy": if config.auto_approve_read_only { "on-request" } else { "on-request" },
            "sandbox": "workspace-write"
        });
        if let Some(model) = config.model.as_deref().filter(|m| !m.is_empty()) {
            open_params["model"] = json!(model);
        }
        let open_method = if let Some(resume) = &resume_id {
            open_params["threadId"] = json!(resume.as_str());
            "thread/resume"
        } else {
            "thread/start"
        };
        let opened = session.rpc_call(open_method, open_params, timeout).await?;
        let thread_id = opened["thread"]["id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(SessionId::from)
            .or(resume_id)
            .unwrap_or_else(SessionId::generate);

        Ok(Self {
            session_id: thread_id,
            ..session
        })
    }

    async fn send_frame(&self, frame: &Value) -> Result<(), ProviderError> {
        let mut bytes = serde_json::to_vec(frame).map_err(|e| {
            ProviderError::protocol_mismatch(format!("JSON encode failed: {e}"))
                .with_provider(ProviderKind::CodexCli)
        })?;
        bytes.push(b'\n');
        let mut writer = self.writer.lock().await;
        writer.write_all(&bytes).await.map_err(|e| {
            ProviderError::transport(format!("Failed writing to Codex stdin: {e}"), false)
                .with_provider(ProviderKind::CodexCli)
        })?;
        writer.flush().await.map_err(|e| {
            ProviderError::transport(format!("Failed flushing Codex stdin: {e}"), false)
                .with_provider(ProviderKind::CodexCli)
        })
    }

    async fn rpc_call(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, ProviderError> {
        let id = self.next_rpc_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.pending_rpc
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id, tx);
        self.send_frame(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        }))
        .await?;
        tokio::time::timeout(timeout, rx)
            .await
            .map_err(|_| {
                self.pending_rpc
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove(&id);
                ProviderError::timeout(format!("Codex RPC `{method}` timed out."))
                    .with_provider(ProviderKind::CodexCli)
            })?
            .map_err(|_| {
                ProviderError::process_exited(format!("Codex closed before answering `{method}`."))
                    .with_provider(ProviderKind::CodexCli)
                    .with_detail(format_stderr_tail(&self.stderr_ring))
            })?
    }
}

#[async_trait]
impl AgentSession for CodexSession {
    fn id(&self) -> &SessionId {
        &self.session_id
    }

    fn provider_kind(&self) -> ProviderKind {
        ProviderKind::CodexCli
    }

    async fn send_turn(&self, prompt: UserPrompt) -> Result<AgentEventStream, ProviderError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(
                ProviderError::process_exited("Codex session has been closed.")
                    .with_provider(ProviderKind::CodexCli),
            );
        }
        let turn_id = TurnId::generate();
        let (tx, rx) = mpsc::channel::<Result<AgentEvent, ProviderError>>(128);
        let (cancel_tx, cancel_rx) = watch::channel(false);

        *self.active_turn.lock().unwrap_or_else(|p| p.into_inner()) = Some(ActiveTurn {
            turn_id: turn_id.clone(),
            events_tx: tx.clone(),
            cancel_tx,
        });

        let _ = tx
            .send(Ok(AgentEvent::TurnStarted {
                turn_id: turn_id.clone(),
            }))
            .await;

        let mut params = json!({
            "threadId": self.session_id.as_str(),
            "input": [{"type": "text", "text": prompt.text, "text_elements": []}],
            "cwd": normalize_workspace(&self.config.workspace_root),
        });
        if let Some(model) = self.config.model.as_deref().filter(|m| !m.is_empty()) {
            params["model"] = json!(model);
        }
        let start_res = self
            .rpc_call("turn/start", params, Duration::from_secs(15))
            .await;
        if let Err(err) = start_res {
            *self.active_turn.lock().unwrap_or_else(|p| p.into_inner()) = None;
            return Err(err);
        }

        // Race incoming turn events against cooperative cancellation for <100ms response.
        let turn_id_for_cancel = turn_id.clone();
        let active_turn = self.active_turn.clone();
        let stream = futures::stream::unfold(
            (rx, false),
            move |(mut rx, finished)| {
                let mut cancel_rx = cancel_rx.clone();
                let turn_id_for_cancel = turn_id_for_cancel.clone();
                let active_turn = active_turn.clone();
                async move {
                    if finished {
                        return None;
                    }
                    tokio::select! {
                        biased;
                        changed = cancel_rx.changed() => {
                            if changed.is_ok() && *cancel_rx.borrow() {
                                *active_turn.lock().unwrap_or_else(|p| p.into_inner()) = None;
                                return Some((
                                    Ok(AgentEvent::TurnCompleted {
                                        turn_id: turn_id_for_cancel,
                                        stop_reason: StopReason::Cancelled,
                                    }),
                                    (rx, true),
                                ));
                            }
                            rx.recv().await.map(|item| (item, (rx, false)))
                        }
                        item = rx.recv() => {
                            item.map(|ev| {
                                let done = matches!(ev, Ok(AgentEvent::TurnCompleted { .. }));
                                (ev, (rx, done))
                            })
                        }
                    }
                }
            },
        )
        .boxed();

        Ok(stream)
    }

    async fn respond_approval(
        &self,
        call_id: ToolCallId,
        decision: ApprovalDecision,
    ) -> Result<(), ProviderError> {
        let pending = self
            .pending_approvals
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&call_id);
        let Some(pending) = pending else {
            return Err(ProviderError::protocol_mismatch(format!(
                "No pending Codex approval for tool call `{call_id}`."
            ))
            .with_provider(ProviderKind::CodexCli));
        };
        let frame = CodexProtocolParser::approval_response_frame(
            &pending.rpc_id,
            &pending.method,
            decision,
        );
        self.send_frame(&frame).await
    }

    async fn cancel_turn(&self, turn_id: &TurnId) -> Result<(), ProviderError> {
        let cancel_tx = self
            .active_turn
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .filter(|t| &t.turn_id == turn_id)
            .map(|t| t.cancel_tx.clone());
        let _ = self
            .send_frame(&json!({
                "jsonrpc": "2.0",
                "method": "turn/interrupt",
                "params": {
                    "threadId": self.session_id.as_str(),
                    "turnId": turn_id.as_str()
                }
            }))
            .await;
        if let Some(tx) = cancel_tx {
            let _ = tx.send(true);
        }
        Ok(())
    }

    async fn close(&self) -> Result<(), ProviderError> {
        self.closed.store(true, Ordering::SeqCst);
        if let Some(turn) = self
            .active_turn
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            let _ = turn.cancel_tx.send(true);
        }
        if let Some(mut child) = self.child.lock().await.take() {
            let _ = child.kill().await;
        }
        if let Some(handle) = self.reader_task.lock().await.take() {
            handle.abort();
        }
        Ok(())
    }
}

fn normalize_workspace(path: &Path) -> String {
    path.display().to_string()
}

fn format_stderr_tail(ring: &Arc<Mutex<VecDeque<String>>>) -> String {
    let guard = ring.lock().unwrap_or_else(|p| p.into_inner());
    guard.iter().cloned().collect::<Vec<_>>().join("\n")
}

fn notify_stream_failure(
    active_turn: &Arc<Mutex<Option<ActiveTurn>>>,
    stderr_ring: &Arc<Mutex<VecDeque<String>>>,
    message: String,
) {
    if let Some(turn) = active_turn.lock().unwrap_or_else(|p| p.into_inner()).take() {
        let err = ProviderError::new(ProviderErrorCode::TransportError, message, false)
            .with_provider(ProviderKind::CodexCli)
            .with_detail(format_stderr_tail(stderr_ring));
        let _ = turn.events_tx.try_send(Err(err));
    }
}
