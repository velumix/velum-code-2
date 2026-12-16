//! Antigravity [`AgentProvider`] & [`AgentSession`] adapter speaking Agent Client
//! Protocol (ACP) over stdio (`agy acp`) or an injectable IPC/duplex transport.

pub mod acp;

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_core::{
    AgentEvent, AgentEventStream, AgentProvider, AgentSession, ApprovalDecision,
    ProviderCapabilities, ProviderError, ProviderKind, SessionConfig, SessionId, StopReason,
    ToolCallId, TurnId, UserPrompt,
};
use async_trait::async_trait;
use futures::StreamExt;
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot, watch, Mutex as AsyncMutex};
use tokio_util::codec::{FramedRead, LinesCodec};

use crate::acp::{AcpProtocolParser, PendingAcpPermission};

const MAX_LINE_BYTES: usize = 4 * 1024 * 1024;

/// Bidirectional byte transport for an Antigravity ACP session.
pub struct AntigravityTransport {
    pub reader: Box<dyn AsyncRead + Unpin + Send + 'static>,
    pub writer: Box<dyn AsyncWrite + Unpin + Send + 'static>,
    pub child: Option<Child>,
}

/// Factory spawning an ACP transport (default: `agy acp`, or custom duplex for tests).
#[async_trait]
pub trait AntigravityTransportFactory: Send + Sync + 'static {
    async fn health_check(&self) -> Result<(), ProviderError>;
    async fn connect(&self, config: &SessionConfig) -> Result<AntigravityTransport, ProviderError>;
}

/// Configuration for [`AntigravityProvider`].
#[derive(Debug, Clone, Default)]
pub struct AntigravityConfig {
    /// Explicit path to `agy` CLI binary; auto-discovered when `None`.
    pub binary_path: Option<PathBuf>,
    /// Extra args passed to `agy acp`.
    pub extra_args: Vec<String>,
    /// Timeout for ACP `initialize` and `session/new` handshakes.
    pub handshake_timeout: Option<Duration>,
}

struct AcpProcessFactory {
    config: AntigravityConfig,
}

impl AcpProcessFactory {
    fn resolve_binary(&self) -> Option<PathBuf> {
        if let Some(p) = self.config.binary_path.as_ref().filter(|p| p.is_file()) {
            return Some(p.clone());
        }
        if let Some(explicit) = std::env::var_os("AGY_CLI_PATH") {
            let p = PathBuf::from(explicit);
            if p.is_file() {
                return Some(p);
            }
        }
        let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).collect())
            .unwrap_or_default();
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            dirs.push(PathBuf::from(local).join("agy/bin"));
        }
        let exts: &[&str] = if cfg!(windows) {
            &[".exe", ".cmd", ".bat", ""]
        } else {
            &[""]
        };
        for dir in dirs {
            for ext in exts {
                let candidate = dir.join(format!("agy{ext}"));
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        None
    }
}

#[async_trait]
impl AntigravityTransportFactory for AcpProcessFactory {
    async fn health_check(&self) -> Result<(), ProviderError> {
        let bin = self.resolve_binary().ok_or_else(|| {
            ProviderError::process_exited("Antigravity CLI (`agy`) was not found.")
                .with_provider(ProviderKind::Antigravity)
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
                ProviderError::timeout("Antigravity `--version` check timed out.")
                    .with_provider(ProviderKind::Antigravity)
            })?
            .map_err(|e| {
                ProviderError::process_exited(format!("Could not run `agy`: {e}"))
                    .with_provider(ProviderKind::Antigravity)
            })?;
        if !out.status.success() {
            return Err(ProviderError::process_exited(format!(
                "`agy --version` exited with {}",
                out.status
            ))
            .with_provider(ProviderKind::Antigravity));
        }
        Ok(())
    }

    async fn connect(&self, config: &SessionConfig) -> Result<AntigravityTransport, ProviderError> {
        let bin = self.resolve_binary().ok_or_else(|| {
            ProviderError::process_exited("Antigravity CLI (`agy`) was not found.")
                .with_provider(ProviderKind::Antigravity)
        })?;
        let mut cmd = Command::new(&bin);
        cmd.arg("acp")
            .args(&self.config.extra_args)
            .current_dir(&config.workspace_root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        for (k, v) in &config.env_overrides {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().map_err(|e| {
            ProviderError::process_exited(format!("Failed to spawn `agy acp`: {e}"))
                .with_provider(ProviderKind::Antigravity)
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            ProviderError::transport("Antigravity stdout pipe unavailable", false)
                .with_provider(ProviderKind::Antigravity)
        })?;
        let stdin = child.stdin.take().ok_or_else(|| {
            ProviderError::transport("Antigravity stdin pipe unavailable", false)
                .with_provider(ProviderKind::Antigravity)
        })?;
        Ok(AntigravityTransport {
            reader: Box::new(stdout),
            writer: Box::new(stdin),
            child: Some(child),
        })
    }
}

/// [`AgentProvider`] implementation backed by Antigravity's ACP protocol.
pub struct AntigravityProvider {
    factory: Arc<dyn AntigravityTransportFactory>,
    handshake_timeout: Duration,
}

impl AntigravityProvider {
    pub fn new(config: AntigravityConfig) -> Self {
        let handshake_timeout = config.handshake_timeout.unwrap_or(Duration::from_secs(15));
        Self {
            factory: Arc::new(AcpProcessFactory { config }),
            handshake_timeout,
        }
    }

    pub fn with_transport_factory(factory: Arc<dyn AntigravityTransportFactory>) -> Self {
        Self {
            factory,
            handshake_timeout: Duration::from_secs(5),
        }
    }
}

impl Default for AntigravityProvider {
    fn default() -> Self {
        Self::new(AntigravityConfig::default())
    }
}

#[async_trait]
impl AgentProvider for AntigravityProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Antigravity
    }

    fn display_name(&self) -> &str {
        "Antigravity"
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
        let transport = self.factory.connect(&config).await?;
        let session =
            AntigravitySession::connect(transport, config, resume_id, self.handshake_timeout)
                .await?;
        Ok(Box::new(session))
    }
}

struct ActiveAcpTurn {
    turn_id: TurnId,
    events_tx: mpsc::Sender<Result<AgentEvent, ProviderError>>,
    cancel_tx: watch::Sender<bool>,
}

struct AntigravitySession {
    session_id: SessionId,
    writer: Arc<AsyncMutex<Box<dyn AsyncWrite + Unpin + Send + 'static>>>,
    next_rpc_id: AtomicU64,
    pending_rpc: Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, ProviderError>>>>>,
    pending_permissions: Arc<Mutex<HashMap<ToolCallId, PendingAcpPermission>>>,
    active_turn: Arc<Mutex<Option<ActiveAcpTurn>>>,
    closed: Arc<AtomicBool>,
    child: Arc<AsyncMutex<Option<Child>>>,
    reader_task: Arc<AsyncMutex<Option<tokio::task::JoinHandle<()>>>>,
}

impl AntigravitySession {
    async fn connect(
        transport: AntigravityTransport,
        config: SessionConfig,
        resume_id: Option<SessionId>,
        timeout: Duration,
    ) -> Result<Self, ProviderError> {
        let writer = Arc::new(AsyncMutex::new(transport.writer));
        let pending_rpc: Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, ProviderError>>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let pending_permissions: Arc<Mutex<HashMap<ToolCallId, PendingAcpPermission>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let active_turn: Arc<Mutex<Option<ActiveAcpTurn>>> = Arc::new(Mutex::new(None));
        let closed = Arc::new(AtomicBool::new(false));

        let reader_handle = {
            let pending_rpc = pending_rpc.clone();
            let pending_permissions = pending_permissions.clone();
            let active_turn = active_turn.clone();
            let closed = closed.clone();
            tokio::spawn(async move {
                let mut framed = FramedRead::new(
                    transport.reader,
                    LinesCodec::new_with_max_length(MAX_LINE_BYTES),
                );
                let parser = AcpProtocolParser::new();

                while let Some(Ok(line)) = framed.next().await {
                    if line.trim().is_empty() {
                        continue;
                    }
                    let Ok(value) = serde_json::from_str::<Value>(&line) else {
                        continue;
                    };

                    // 1. JSON-RPC response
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
                                        .unwrap_or("Antigravity ACP error")
                                        .to_owned();
                                    Err(ProviderError::protocol_mismatch(msg)
                                        .with_provider(ProviderKind::Antigravity))
                                } else {
                                    Ok(value["result"].clone())
                                };
                                let _ = tx.send(res);
                            }
                        }
                        continue;
                    }

                    // 2. Server-initiated permission request
                    if value.get("id").is_some() {
                        if let Some(perm) = parser.parse_permission_request(&value) {
                            let call_id = perm.call_id.clone();
                            let tool_name = perm.tool_name.clone();
                            let arguments = perm.arguments.clone();
                            let preview_diff = perm.preview_diff.clone();
                            pending_permissions
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .insert(call_id.clone(), perm);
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

                    // 3. ACP `session/update` notifications
                    let active_info = active_turn
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .as_ref()
                        .map(|t| (t.turn_id.clone(), t.events_tx.clone()));
                    if let Some((turn_id, tx)) = active_info {
                        for ev in parser.parse_notification(&turn_id, &value) {
                            let _ = tx.send(Ok(ev)).await;
                        }
                    }
                }

                let exit_err = ProviderError::transport(
                    "Antigravity ACP transport closed unexpectedly.",
                    true,
                )
                .with_provider(ProviderKind::Antigravity);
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
            writer,
            next_rpc_id: AtomicU64::new(1),
            pending_rpc,
            pending_permissions,
            active_turn,
            closed,
            child: Arc::new(AsyncMutex::new(transport.child)),
            reader_task: Arc::new(AsyncMutex::new(Some(reader_handle))),
        };

        let _ = session
            .rpc_call(
                "initialize",
                json!({
                    "protocolVersion": 1,
                    "clientInfo": { "name": "agent_core", "version": env!("CARGO_PKG_VERSION") }
                }),
                timeout,
            )
            .await?;

        let cwd = config.workspace_root.display().to_string();
        let (method, params) = match &resume_id {
            Some(id) => (
                "session/load",
                json!({ "sessionId": id.as_str(), "cwd": cwd, "mcpServers": [] }),
            ),
            None => ("session/new", json!({ "cwd": cwd, "mcpServers": [] })),
        };
        let opened = session.rpc_call(method, params, timeout).await?;
        let session_id = opened["sessionId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(SessionId::from)
            .or(resume_id)
            .unwrap_or_else(SessionId::generate);

        Ok(Self {
            session_id,
            ..session
        })
    }

    async fn send_frame(&self, frame: &Value) -> Result<(), ProviderError> {
        let mut bytes = serde_json::to_vec(frame).map_err(|e| {
            ProviderError::protocol_mismatch(format!("JSON encode failed: {e}"))
                .with_provider(ProviderKind::Antigravity)
        })?;
        bytes.push(b'\n');
        let mut writer = self.writer.lock().await;
        writer.write_all(&bytes).await.map_err(|e| {
            ProviderError::transport(format!("Failed writing to Antigravity ACP: {e}"), false)
                .with_provider(ProviderKind::Antigravity)
        })?;
        writer.flush().await.map_err(|e| {
            ProviderError::transport(format!("Failed flushing Antigravity ACP: {e}"), false)
                .with_provider(ProviderKind::Antigravity)
        })
    }

    fn register_rpc(&self) -> (u64, oneshot::Receiver<Result<Value, ProviderError>>) {
        let id = self.next_rpc_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.pending_rpc
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id, tx);
        (id, rx)
    }

    async fn rpc_call(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, ProviderError> {
        let (id, rx) = self.register_rpc();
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
                ProviderError::timeout(format!("Antigravity ACP `{method}` timed out."))
                    .with_provider(ProviderKind::Antigravity)
            })?
            .map_err(|_| {
                ProviderError::transport(
                    format!("Antigravity closed before answering `{method}`."),
                    true,
                )
                .with_provider(ProviderKind::Antigravity)
            })?
    }
}

#[async_trait]
impl AgentSession for AntigravitySession {
    fn id(&self) -> &SessionId {
        &self.session_id
    }

    fn provider_kind(&self) -> ProviderKind {
        ProviderKind::Antigravity
    }

    async fn send_turn(&self, prompt: UserPrompt) -> Result<AgentEventStream, ProviderError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(
                ProviderError::process_exited("Antigravity session has been closed.")
                    .with_provider(ProviderKind::Antigravity),
            );
        }
        let turn_id = TurnId::generate();
        let (tx, rx) = mpsc::channel::<Result<AgentEvent, ProviderError>>(128);
        let (cancel_tx, cancel_rx) = watch::channel(false);

        *self.active_turn.lock().unwrap_or_else(|p| p.into_inner()) = Some(ActiveAcpTurn {
            turn_id: turn_id.clone(),
            events_tx: tx.clone(),
            cancel_tx,
        });
        let _ = tx
            .send(Ok(AgentEvent::TurnStarted {
                turn_id: turn_id.clone(),
            }))
            .await;

        let (rpc_id, prompt_rx) = self.register_rpc();
        self.send_frame(&json!({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "method": "session/prompt",
            "params": {
                "sessionId": self.session_id.as_str(),
                "prompt": [{ "type": "text", "text": prompt.text }]
            }
        }))
        .await?;

        // Wait for the ACP `session/prompt` response in the background and emit TurnCompleted.
        let tx_done = tx.clone();
        let turn_id_done = turn_id.clone();
        let active_turn_done = self.active_turn.clone();
        tokio::spawn(async move {
            match prompt_rx.await {
                Ok(Ok(result)) => {
                    let stop_reason = AcpProtocolParser::parse_stop_reason(&result);
                    let _ = tx_done
                        .send(Ok(AgentEvent::TurnCompleted {
                            turn_id: turn_id_done,
                            stop_reason,
                        }))
                        .await;
                }
                Ok(Err(err)) => {
                    let _ = tx_done.send(Err(err)).await;
                }
                Err(_) => {}
            }
            *active_turn_done.lock().unwrap_or_else(|p| p.into_inner()) = None;
        });

        let turn_id_cancel = turn_id.clone();
        let active_turn = self.active_turn.clone();
        let stream = futures::stream::unfold((rx, false), move |(mut rx, finished)| {
            let mut cancel_rx = cancel_rx.clone();
            let turn_id_cancel = turn_id_cancel.clone();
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
                                    turn_id: turn_id_cancel,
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
        })
        .boxed();

        Ok(stream)
    }

    async fn respond_approval(
        &self,
        call_id: ToolCallId,
        decision: ApprovalDecision,
    ) -> Result<(), ProviderError> {
        let pending = self
            .pending_permissions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&call_id);
        let Some(pending) = pending else {
            return Err(ProviderError::protocol_mismatch(format!(
                "No pending Antigravity permission for `{call_id}`."
            ))
            .with_provider(ProviderKind::Antigravity));
        };
        let frame = AcpProtocolParser::permission_response_frame(&pending, decision);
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
                "method": "session/cancel",
                "params": { "sessionId": self.session_id.as_str() }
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
