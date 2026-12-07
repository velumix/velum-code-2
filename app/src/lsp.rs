//! Lightweight async stdio JSON-RPC 2.0 Language Server Protocol (LSP) client
//! and `gpui-component` editor providers (`CompletionProvider`, `HoverProvider`,
//! `DefinitionProvider`) plus live `Diagnostic` streaming.
//!
//! Spawns installed language servers on demand per language family (`rust-analyzer`,
//! `typescript-language-server`, `basedpyright`/`pyright`, `clangd`, `gopls`) and
//! degrades silently when a server binary is not installed on `PATH`.
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::Result;
use futures::channel::{mpsc, oneshot};
use gpui::{App, Entity, SharedString, Task, Window};
use gpui_component::highlighter::Diagnostic;
use gpui_component::input::{
    CodeActionProvider, CompletionProvider, DefinitionProvider, EditorState, HoverProvider, Rope,
    RopeExt as _,
};
use lsp_types::{
    CodeAction, CodeActionOrCommand, CompletionContext, CompletionResponse,
    DocumentChangeOperation, DocumentChanges, DocumentSymbol, DocumentSymbolResponse,
    GotoDefinitionResponse, Hover, LocationLink, OneOf, Position, SymbolInformation, SymbolKind,
    TextEdit, Uri, WorkspaceEdit,
};
use serde_json::{json, Value};

use crate::toolchains;

/// One batch of published diagnostics for a workspace file.
#[derive(Clone, Debug)]
pub struct DiagnosticUpdate {
    pub path: PathBuf,
    pub diagnostics: Vec<Diagnostic>,
}

/// One symbol item returned by `textDocument/documentSymbol` or `workspace/symbol`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SymbolItem {
    pub name: String,
    pub kind: &'static str,
    pub container: Option<String>,
    pub path: PathBuf,
    pub line: u32,
    pub column: u32,
}

/// One executable LSP code action / quick fix (`Ctrl+.`).
#[derive(Clone, Debug)]
pub struct QuickFixItem {
    pub title: String,
    pub kind: String,
    pub is_preferred: bool,
    pub edits: Vec<(PathBuf, Vec<TextEdit>)>,
}

fn lsp_language_id(canonical: &str) -> &'static str {
    match canonical {
        "luau" => "luau",
        "rust" => "rust",
        "typescript" => "typescript",
        "tsx" => "typescriptreact",
        "javascript" => "javascript",
        "python" => "python",
        "c" => "c",
        "cpp" => "cpp",
        "go" => "go",
        "zig" => "zig",
        "csharp" => "csharp",
        _ => "plaintext",
    }
}

type PendingRpcMap = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

struct LspClient {
    stdin: Arc<Mutex<ChildStdin>>,
    next_id: AtomicU64,
    pending: PendingRpcMap,
    ready: Arc<AtomicBool>,
    child: Mutex<Child>,
}

impl Drop for LspClient {
    fn drop(&mut self) {
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl LspClient {
    fn spawn(
        server_key: &'static str,
        resolved: toolchains::ResolvedCommand,
        workspace: PathBuf,
        diag_tx: mpsc::UnboundedSender<DiagnosticUpdate>,
    ) -> Option<Arc<Self>> {
        let mut cmd = Command::new(&resolved.program);
        cmd.args(&resolved.args)
            .current_dir(&workspace)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let mut child = cmd.spawn().ok()?;
        let stdin = Arc::new(Mutex::new(child.stdin.take()?));
        let stdout = child.stdout.take()?;
        let pending: PendingRpcMap = Arc::new(Mutex::new(HashMap::new()));
        let ready = Arc::new(AtomicBool::new(false));

        let reader_pending = pending.clone();
        let reader_stdin = stdin.clone();
        let _ = std::thread::Builder::new()
            .name(format!("velum-lsp-{server_key}"))
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                while let Ok(Some(msg)) = read_rpc_message(&mut reader) {
                    if let Some(id) = msg.get("id").and_then(Value::as_u64) {
                        if msg.get("method").is_some() {
                            // Server-to-client request: reply null so servers don't stall.
                            let reply = json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": Value::Null,
                            });
                            if let Ok(mut w) = reader_stdin.lock() {
                                let _ = write_rpc_message(&mut *w, &reply);
                            }
                            continue;
                        }
                        if let Some(tx) = reader_pending.lock().ok().and_then(|mut m| m.remove(&id))
                        {
                            if let Some(err) = msg.get("error") {
                                let msg_text = err
                                    .get("message")
                                    .and_then(Value::as_str)
                                    .unwrap_or("LSP error")
                                    .to_owned();
                                let _ = tx.send(Err(msg_text));
                            } else {
                                let _ =
                                    tx.send(Ok(msg.get("result").cloned().unwrap_or(Value::Null)));
                            }
                        }
                    } else if msg.get("method").and_then(Value::as_str)
                        == Some("textDocument/publishDiagnostics")
                    {
                        if let Some(update) = parse_publish_diagnostics(msg.get("params")) {
                            let _ = diag_tx.unbounded_send(update);
                        }
                    }
                }
                if let Ok(mut map) = reader_pending.lock() {
                    for (_, tx) in map.drain() {
                        let _ = tx.send(Err("Language server exited".into()));
                    }
                }
            });

        let client = Arc::new(Self {
            stdin,
            next_id: AtomicU64::new(1),
            pending,
            ready,
            child: Mutex::new(child),
        });

        // Perform the LSP initialize -> initialized handshake off the UI thread.
        let init_client = client.clone();
        let root_uri = path_to_uri_string(&workspace);
        let root_name = workspace
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("workspace")
            .to_owned();
        std::thread::spawn(move || {
            let params = json!({
                "processId": std::process::id(),
                "rootUri": root_uri,
                "workspaceFolders": [{ "uri": root_uri, "name": root_name }],
                "capabilities": {
                    "textDocument": {
                        "synchronization": {
                            "dynamicRegistration": false,
                            "didSave": true
                        },
                        "completion": {
                            "completionItem": {
                                "snippetSupport": false,
                                "documentationFormat": ["markdown", "plaintext"]
                            }
                        },
                        "hover": {
                            "contentFormat": ["markdown", "plaintext"]
                        },
                        "definition": {
                            "linkSupport": true
                        },
                        "codeAction": {
                            "codeActionLiteralSupport": {
                                "codeActionKind": {
                                    "valueSet": [
                                        "quickfix",
                                        "refactor",
                                        "source",
                                        "source.organizeImports"
                                    ]
                                }
                            }
                        },
                        "formatting": {
                            "dynamicRegistration": false
                        },
                        "rename": {
                            "prepareSupport": false
                        },
                        "documentSymbol": {
                            "hierarchicalDocumentSymbolSupport": true
                        },
                        "publishDiagnostics": {
                            "relatedInformation": true
                        }
                    }
                }
            });
            let rx = init_client.request("initialize", params);
            if futures::executor::block_on(rx).is_ok() {
                init_client.notify("initialized", json!({}));
                init_client.ready.store(true, Ordering::Release);
            }
        });

        Some(client)
    }

    fn request(&self, method: &str, params: Value) -> oneshot::Receiver<Result<Value, String>> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        if let Ok(mut pending) = self.pending.lock() {
            pending.insert(id, tx);
        }
        let body = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let write_ok = self
            .stdin
            .lock()
            .ok()
            .and_then(|mut w| write_rpc_message(&mut *w, &body).ok())
            .is_some();
        if !write_ok {
            if let Ok(mut pending) = self.pending.lock() {
                if let Some(tx) = pending.remove(&id) {
                    let _ = tx.send(Err("Failed to write to language server".into()));
                }
            }
        }
        rx
    }

    fn notify(&self, method: &str, params: Value) {
        let body = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        if let Ok(mut w) = self.stdin.lock() {
            let _ = write_rpc_message(&mut *w, &body);
        }
    }
}

enum ServerSlot {
    Running(Arc<LspClient>),
    Unavailable,
}

/// Workspace-scoped manager that lazily spawns one language server per language
/// family and streams diagnostics back to the editor.
pub struct LspManager {
    workspace: Mutex<PathBuf>,
    servers: Mutex<HashMap<&'static str, ServerSlot>>,
    versions: Mutex<HashMap<PathBuf, i32>>,
    diag_tx: mpsc::UnboundedSender<DiagnosticUpdate>,
}

impl LspManager {
    pub fn new(workspace: PathBuf) -> (Arc<Self>, mpsc::UnboundedReceiver<DiagnosticUpdate>) {
        let (diag_tx, diag_rx) = mpsc::unbounded();
        let manager = Arc::new(Self {
            workspace: Mutex::new(workspace),
            servers: Mutex::new(HashMap::new()),
            versions: Mutex::new(HashMap::new()),
            diag_tx,
        });
        (manager, diag_rx)
    }

    pub fn set_workspace(&self, workspace: PathBuf) {
        let changed = {
            let Ok(mut current) = self.workspace.lock() else {
                return;
            };
            if *current == workspace {
                false
            } else {
                *current = workspace;
                true
            }
        };
        if changed {
            if let Ok(mut servers) = self.servers.lock() {
                servers.clear();
            }
            if let Ok(mut versions) = self.versions.lock() {
                versions.clear();
            }
        }
    }

    /// Drops any cached server (or `Unavailable` marker) for `key` so installing
    /// a language server lets it spin up immediately on the next `did_open`.
    pub fn reset_server(&self, key: &str) {
        if let Ok(mut servers) = self.servers.lock() {
            servers.remove(key);
        }
    }

    fn client_for(&self, language_id: &str) -> Option<Arc<LspClient>> {
        let spec = toolchains::spec_for_language(language_id)?;
        {
            let servers = self.servers.lock().ok()?;
            if let Some(slot) = servers.get(spec.key) {
                return match slot {
                    ServerSlot::Running(client) => Some(client.clone()),
                    ServerSlot::Unavailable => None,
                };
            }
        }
        let workspace = self.workspace.lock().ok()?.clone();
        let spawned = toolchains::resolve_lsp_command(language_id, &workspace)
            .and_then(|cmd| LspClient::spawn(spec.key, cmd, workspace, self.diag_tx.clone()));
        let mut servers = self.servers.lock().ok()?;
        match spawned {
            Some(client) => {
                servers.insert(spec.key, ServerSlot::Running(client.clone()));
                Some(client)
            }
            None => {
                servers.insert(spec.key, ServerSlot::Unavailable);
                None
            }
        }
    }

    /// Announces an opened buffer to the language server off the UI thread.
    pub fn did_open(self: &Arc<Self>, path: PathBuf, language_id: String, text: String) {
        let this = self.clone();
        std::thread::spawn(move || {
            let Some(client) = this.client_for(&language_id) else {
                return;
            };
            let version = 1;
            if let Ok(mut versions) = this.versions.lock() {
                versions.insert(path.clone(), version);
            }
            let uri = path_to_uri_string(&path);
            client.notify(
                "textDocument/didOpen",
                json!({
                    "textDocument": {
                        "uri": uri,
                        "languageId": lsp_language_id(&language_id),
                        "version": version,
                        "text": text,
                    }
                }),
            );
        });
    }

    pub fn did_change(self: &Arc<Self>, path: PathBuf, language_id: String, text: String) {
        let this = self.clone();
        std::thread::spawn(move || {
            let Some(client) = this.client_for(&language_id) else {
                return;
            };
            let version = {
                let Ok(mut versions) = this.versions.lock() else {
                    return;
                };
                let entry = versions.entry(path.clone()).or_insert(1);
                *entry += 1;
                *entry
            };
            let uri = path_to_uri_string(&path);
            client.notify(
                "textDocument/didChange",
                json!({
                    "textDocument": { "uri": uri, "version": version },
                    "contentChanges": [{ "text": text }],
                }),
            );
        });
    }

    pub fn did_save(self: &Arc<Self>, path: PathBuf, language_id: String, text: String) {
        let this = self.clone();
        std::thread::spawn(move || {
            let Some(client) = this.client_for(&language_id) else {
                return;
            };
            let uri = path_to_uri_string(&path);
            client.notify(
                "textDocument/didSave",
                json!({
                    "textDocument": { "uri": uri },
                    "text": text,
                }),
            );
        });
    }

    pub fn did_close(self: &Arc<Self>, path: PathBuf, language_id: String) {
        let this = self.clone();
        std::thread::spawn(move || {
            if let Ok(mut versions) = this.versions.lock() {
                versions.remove(&path);
            }
            let Some(spec) = toolchains::spec_for_language(&language_id) else {
                return;
            };
            let client = this
                .servers
                .lock()
                .ok()
                .and_then(|s| match s.get(spec.key) {
                    Some(ServerSlot::Running(c)) => Some(c.clone()),
                    _ => None,
                });
            if let Some(client) = client {
                let uri = path_to_uri_string(&path);
                client.notify(
                    "textDocument/didClose",
                    json!({ "textDocument": { "uri": uri } }),
                );
            }
        });
    }

    fn request_hover(
        &self,
        path: &Path,
        language_id: &str,
        pos: Position,
    ) -> Option<oneshot::Receiver<Result<Value, String>>> {
        let client = self.client_for(language_id)?;
        if !client.ready.load(Ordering::Acquire) {
            return None;
        }
        Some(client.request(
            "textDocument/hover",
            json!({
                "textDocument": { "uri": path_to_uri_string(path) },
                "position": { "line": pos.line, "character": pos.character },
            }),
        ))
    }

    fn request_completions(
        &self,
        path: &Path,
        language_id: &str,
        pos: Position,
    ) -> Option<oneshot::Receiver<Result<Value, String>>> {
        let client = self.client_for(language_id)?;
        if !client.ready.load(Ordering::Acquire) {
            return None;
        }
        Some(client.request(
            "textDocument/completion",
            json!({
                "textDocument": { "uri": path_to_uri_string(path) },
                "position": { "line": pos.line, "character": pos.character },
            }),
        ))
    }

    fn request_definition(
        &self,
        path: &Path,
        language_id: &str,
        pos: Position,
    ) -> Option<oneshot::Receiver<Result<Value, String>>> {
        let client = self.client_for(language_id)?;
        if !client.ready.load(Ordering::Acquire) {
            return None;
        }
        Some(client.request(
            "textDocument/definition",
            json!({
                "textDocument": { "uri": path_to_uri_string(path) },
                "position": { "line": pos.line, "character": pos.character },
            }),
        ))
    }

    fn request_code_actions(
        &self,
        path: &Path,
        language_id: &str,
        start: Position,
        end: Position,
    ) -> Option<oneshot::Receiver<Result<Value, String>>> {
        let client = self.client_for(language_id)?;
        if !client.ready.load(Ordering::Acquire) {
            return None;
        }
        Some(client.request(
            "textDocument/codeAction",
            json!({
                "textDocument": { "uri": path_to_uri_string(path) },
                "range": {
                    "start": { "line": start.line, "character": start.character },
                    "end": { "line": end.line, "character": end.character },
                },
                "context": { "diagnostics": [] }
            }),
        ))
    }

    /// Requests executable LSP code actions / quick fixes (`Ctrl+.`) and extracts
    /// their workspace edits ready to apply.
    pub fn fetch_code_actions(
        &self,
        path: &Path,
        language_id: &str,
        start: Position,
        end: Position,
    ) -> Option<oneshot::Receiver<Result<Vec<QuickFixItem>, String>>> {
        let rx = self.request_code_actions(path, language_id, start, end)?;
        let (tx, out_rx) = oneshot::channel();
        std::thread::spawn(move || {
            let res = match futures::executor::block_on(rx) {
                Ok(Ok(val)) if !val.is_null() => Ok(parse_quick_fixes(val)),
                Ok(Ok(_)) => Ok(Vec::new()),
                Ok(Err(e)) => Err(e),
                Err(_) => Err("Language server disconnected".into()),
            };
            let _ = tx.send(res);
        });
        Some(out_rx)
    }

    /// Requests whole-document formatting edits (`textDocument/formatting`).
    pub fn request_formatting(
        &self,
        path: &Path,
        language_id: &str,
        tab_size: u32,
        insert_spaces: bool,
    ) -> Option<oneshot::Receiver<Result<Vec<TextEdit>, String>>> {
        let client = self.client_for(language_id)?;
        if !client.ready.load(Ordering::Acquire) {
            return None;
        }
        let rx = client.request(
            "textDocument/formatting",
            json!({
                "textDocument": { "uri": path_to_uri_string(path) },
                "options": {
                    "tabSize": tab_size,
                    "insertSpaces": insert_spaces,
                }
            }),
        );
        let (tx, out_rx) = oneshot::channel();
        std::thread::spawn(move || {
            let res = match futures::executor::block_on(rx) {
                Ok(Ok(val)) if !val.is_null() => serde_json::from_value::<Vec<TextEdit>>(val)
                    .map_err(|e| format!("Invalid formatting response: {e}")),
                Ok(Ok(_)) => Ok(Vec::new()),
                Ok(Err(e)) => Err(e),
                Err(_) => Err("Language server disconnected".into()),
            };
            let _ = tx.send(res);
        });
        Some(out_rx)
    }

    /// Requests cross-file symbol rename edits (`textDocument/rename`).
    pub fn request_rename(
        &self,
        path: &Path,
        language_id: &str,
        pos: Position,
        new_name: String,
    ) -> Option<oneshot::Receiver<Result<WorkspaceEdit, String>>> {
        let client = self.client_for(language_id)?;
        if !client.ready.load(Ordering::Acquire) {
            return None;
        }
        let rx = client.request(
            "textDocument/rename",
            json!({
                "textDocument": { "uri": path_to_uri_string(path) },
                "position": { "line": pos.line, "character": pos.character },
                "newName": new_name,
            }),
        );
        let (tx, out_rx) = oneshot::channel();
        std::thread::spawn(move || {
            let res = match futures::executor::block_on(rx) {
                Ok(Ok(val)) if !val.is_null() => serde_json::from_value::<WorkspaceEdit>(val)
                    .map_err(|e| format!("Invalid rename response: {e}")),
                Ok(Ok(_)) => Err("Symbol cannot be renamed here.".into()),
                Ok(Err(e)) => Err(e),
                Err(_) => Err("Language server disconnected".into()),
            };
            let _ = tx.send(res);
        });
        Some(out_rx)
    }

    /// Requests document symbols (`textDocument/documentSymbol`) for `Ctrl+Shift+O`.
    pub fn request_document_symbols(
        &self,
        path: &Path,
        language_id: &str,
    ) -> Option<oneshot::Receiver<Result<Vec<SymbolItem>, String>>> {
        let client = self.client_for(language_id)?;
        if !client.ready.load(Ordering::Acquire) {
            return None;
        }
        let rx = client.request(
            "textDocument/documentSymbol",
            json!({
                "textDocument": { "uri": path_to_uri_string(path) },
            }),
        );
        let fallback_path = path.to_path_buf();
        let (tx, out_rx) = oneshot::channel();
        std::thread::spawn(move || {
            let res = match futures::executor::block_on(rx) {
                Ok(Ok(val)) if !val.is_null() => {
                    match serde_json::from_value::<DocumentSymbolResponse>(val) {
                        Ok(resp) => Ok(flatten_document_symbols(resp, &fallback_path)),
                        Err(e) => Err(format!("Invalid documentSymbol response: {e}")),
                    }
                }
                Ok(Ok(_)) => Ok(Vec::new()),
                Ok(Err(e)) => Err(e),
                Err(_) => Err("Language server disconnected".into()),
            };
            let _ = tx.send(res);
        });
        Some(out_rx)
    }

    /// Requests workspace symbols (`workspace/symbol`) across any active server for `Ctrl+T`.
    pub fn request_workspace_symbols(
        &self,
        preferred_language: Option<&str>,
        query: String,
    ) -> Option<oneshot::Receiver<Result<Vec<SymbolItem>, String>>> {
        let client = preferred_language
            .and_then(|lang| self.client_for(lang))
            .or_else(|| {
                self.servers.lock().ok().and_then(|map| {
                    map.values().find_map(|slot| match slot {
                        ServerSlot::Running(c) if c.ready.load(Ordering::Acquire) => {
                            Some(c.clone())
                        }
                        _ => None,
                    })
                })
            })?;
        if !client.ready.load(Ordering::Acquire) {
            return None;
        }
        let rx = client.request("workspace/symbol", json!({ "query": query }));
        let (tx, out_rx) = oneshot::channel();
        std::thread::spawn(move || {
            let res = match futures::executor::block_on(rx) {
                Ok(Ok(val)) if !val.is_null() => {
                    match serde_json::from_value::<Vec<SymbolInformation>>(val) {
                        Ok(list) => Ok(symbol_infos_to_items(list)),
                        Err(e) => Err(format!("Invalid workspace/symbol response: {e}")),
                    }
                }
                Ok(Ok(_)) => Ok(Vec::new()),
                Ok(Err(e)) => Err(e),
                Err(_) => Err("Language server disconnected".into()),
            };
            let _ = tx.send(res);
        });
        Some(out_rx)
    }
}

/// Per-buffer provider wiring `EditorState::lsp_mut()` to `LspManager`.
pub struct LspEditorProvider {
    manager: Arc<LspManager>,
    path: PathBuf,
    language_id: String,
}

impl LspEditorProvider {
    pub fn new(manager: Arc<LspManager>, path: PathBuf, language_id: String) -> Self {
        Self {
            manager,
            path,
            language_id,
        }
    }
}

impl HoverProvider for LspEditorProvider {
    fn hover(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Option<Hover>>> {
        let pos = text.offset_to_position(offset);
        let Some(rx) = self
            .manager
            .request_hover(&self.path, &self.language_id, pos)
        else {
            return Task::ready(Ok(None));
        };
        cx.spawn(async move |_| match rx.await {
            Ok(Ok(val)) if !val.is_null() => Ok(serde_json::from_value::<Hover>(val).ok()),
            _ => Ok(None),
        })
    }
}

impl CompletionProvider for LspEditorProvider {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        _: CompletionContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<CompletionResponse>> {
        let pos = text.offset_to_position(offset);
        let Some(rx) = self
            .manager
            .request_completions(&self.path, &self.language_id, pos)
        else {
            return Task::ready(Ok(CompletionResponse::Array(Vec::new())));
        };
        cx.spawn(async move |_| match rx.await {
            Ok(Ok(val)) if !val.is_null() => Ok(serde_json::from_value::<CompletionResponse>(val)
                .unwrap_or_else(|_| CompletionResponse::Array(Vec::new()))),
            _ => Ok(CompletionResponse::Array(Vec::new())),
        })
    }

    fn is_completion_trigger(&self, _offset: usize, new_text: &str, _cx: &mut App) -> bool {
        matches!(new_text, "." | ":" | "(" | "/")
            || new_text
                .chars()
                .last()
                .is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    }
}

impl DefinitionProvider for LspEditorProvider {
    fn definitions(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<LocationLink>>> {
        let pos = text.offset_to_position(offset);
        let Some(rx) = self
            .manager
            .request_definition(&self.path, &self.language_id, pos)
        else {
            return Task::ready(Ok(Vec::new()));
        };
        cx.spawn(async move |_| match rx.await {
            Ok(Ok(val)) if !val.is_null() => {
                let parsed = serde_json::from_value::<GotoDefinitionResponse>(val).ok();
                Ok(parsed.map(normalize_definitions).unwrap_or_default())
            }
            _ => Ok(Vec::new()),
        })
    }
}

impl CodeActionProvider for LspEditorProvider {
    fn id(&self) -> SharedString {
        "velum-lsp".into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: std::ops::Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<CodeAction>>> {
        let (start, end) = {
            let rope = state.read(cx).text();
            (
                rope.offset_to_position(range.start),
                rope.offset_to_position(range.end),
            )
        };
        let Some(rx) = self
            .manager
            .request_code_actions(&self.path, &self.language_id, start, end)
        else {
            return Task::ready(Ok(Vec::new()));
        };
        cx.spawn(async move |_| match rx.await {
            Ok(Ok(val)) if !val.is_null() => {
                let items =
                    serde_json::from_value::<Vec<CodeActionOrCommand>>(val).unwrap_or_default();
                let actions = items
                    .into_iter()
                    .filter_map(|item| match item {
                        CodeActionOrCommand::CodeAction(a) => Some(a),
                        CodeActionOrCommand::Command(_) => None,
                    })
                    .collect();
                Ok(actions)
            }
            _ => Ok(Vec::new()),
        })
    }

    fn perform_code_action(
        &self,
        state: Entity<EditorState>,
        action: CodeAction,
        _push_to_history: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>> {
        if let Some(edit) = action.edit {
            let file_edits = extract_workspace_edits(&edit);
            let target_norm =
                std::fs::canonicalize(&self.path).unwrap_or_else(|_| self.path.clone());
            for (path, edits) in file_edits {
                let norm = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                if norm == target_norm {
                    state.update(cx, |s, cx| {
                        let current = s.value().to_string();
                        let updated = apply_text_edits(&current, &edits);
                        if updated != current {
                            let pos = s.cursor_position();
                            s.set_value(updated, window, cx);
                            s.set_cursor_position(pos, window, cx);
                        }
                    });
                } else if let Ok(raw) = std::fs::read_to_string(&path) {
                    let has_crlf = raw.contains("\r\n");
                    let lf = if has_crlf {
                        raw.replace("\r\n", "\n")
                    } else {
                        raw
                    };
                    let updated = apply_text_edits(&lf, &edits);
                    let disk = if has_crlf {
                        updated.replace('\n', "\r\n")
                    } else {
                        updated
                    };
                    let _ = std::fs::write(&path, disk);
                }
            }
        }
        Task::ready(Ok(()))
    }
}

/// Extracts executable `QuickFixItem`s from a raw `textDocument/codeAction` JSON response.
pub fn parse_quick_fixes(val: Value) -> Vec<QuickFixItem> {
    let items = serde_json::from_value::<Vec<CodeActionOrCommand>>(val).unwrap_or_default();
    let mut out = Vec::new();
    for item in items {
        let CodeActionOrCommand::CodeAction(action) = item else {
            continue;
        };
        let Some(edit) = action.edit else {
            continue;
        };
        let edits = extract_workspace_edits(&edit);
        if edits.is_empty() {
            continue;
        }
        let kind = action
            .kind
            .map(|k| k.as_str().to_owned())
            .unwrap_or_else(|| "quickfix".into());
        out.push(QuickFixItem {
            title: action.title,
            kind,
            is_preferred: action.is_preferred.unwrap_or(false),
            edits,
        });
    }
    out.sort_by_key(|a| std::cmp::Reverse(a.is_preferred));
    out
}

/// Extracts per-file `TextEdit` lists from an LSP `WorkspaceEdit` (supporting
/// both `changes` and `document_changes`).
pub fn extract_workspace_edits(edit: &WorkspaceEdit) -> Vec<(PathBuf, Vec<TextEdit>)> {
    let mut map: HashMap<PathBuf, Vec<TextEdit>> = HashMap::new();
    if let Some(changes) = &edit.changes {
        for (uri, edits) in changes {
            if let Some(path) = uri_to_path(uri) {
                map.entry(path).or_default().extend(edits.iter().cloned());
            }
        }
    }
    if let Some(doc_changes) = &edit.document_changes {
        match doc_changes {
            DocumentChanges::Edits(doc_edits) => {
                for de in doc_edits {
                    if let Some(path) = uri_to_path(&de.text_document.uri) {
                        let entry = map.entry(path).or_default();
                        for e in &de.edits {
                            match e {
                                OneOf::Left(te) => entry.push(te.clone()),
                                OneOf::Right(ate) => entry.push(ate.text_edit.clone()),
                            }
                        }
                    }
                }
            }
            DocumentChanges::Operations(ops) => {
                for op in ops {
                    if let DocumentChangeOperation::Edit(de) = op {
                        if let Some(path) = uri_to_path(&de.text_document.uri) {
                            let entry = map.entry(path).or_default();
                            for e in &de.edits {
                                match e {
                                    OneOf::Left(te) => entry.push(te.clone()),
                                    OneOf::Right(ate) => entry.push(ate.text_edit.clone()),
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    map.into_iter().collect()
}

/// Applies a batch of LSP `TextEdit`s to LF-normalized `text` by sorting in
/// reverse document order so earlier byte ranges remain valid.
pub fn apply_text_edits(text: &str, edits: &[TextEdit]) -> String {
    if edits.is_empty() {
        return text.to_owned();
    }
    let line_starts = compute_line_starts(text);
    let mut indexed: Vec<(usize, usize, &str)> = edits
        .iter()
        .map(|edit| {
            let start = position_to_byte_offset(text, &line_starts, edit.range.start);
            let end = position_to_byte_offset(text, &line_starts, edit.range.end).max(start);
            (start, end, edit.new_text.as_str())
        })
        .collect();
    indexed.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));

    let mut out = text.to_owned();
    let mut last_start = out.len();
    for (start, end, replacement) in indexed {
        if end > last_start || end > out.len() || start > end {
            continue;
        }
        let normalized = replacement.replace("\r\n", "\n");
        out.replace_range(start..end, &normalized);
        last_start = start;
    }
    out
}

fn compute_line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0];
    for (idx, b) in text.bytes().enumerate() {
        if b == b'\n' {
            starts.push(idx + 1);
        }
    }
    starts
}

fn position_to_byte_offset(text: &str, line_starts: &[usize], pos: Position) -> usize {
    let line = pos.line as usize;
    if line >= line_starts.len() {
        return text.len();
    }
    let line_start = line_starts[line];
    let line_end = if line + 1 < line_starts.len() {
        line_starts[line + 1].saturating_sub(1)
    } else {
        text.len()
    };
    let slice = &text[line_start..line_end.min(text.len())];
    let mut utf16 = 0u32;
    for (byte_idx, ch) in slice.char_indices() {
        if utf16 >= pos.character {
            return line_start + byte_idx;
        }
        utf16 += ch.len_utf16() as u32;
    }
    line_start + slice.len()
}

fn symbol_kind_label(kind: SymbolKind) -> &'static str {
    match kind {
        SymbolKind::FUNCTION => "fn",
        SymbolKind::METHOD => "method",
        SymbolKind::CONSTRUCTOR => "ctor",
        SymbolKind::STRUCT => "struct",
        SymbolKind::CLASS => "class",
        SymbolKind::ENUM => "enum",
        SymbolKind::ENUM_MEMBER => "variant",
        SymbolKind::INTERFACE => "trait",
        SymbolKind::MODULE | SymbolKind::NAMESPACE | SymbolKind::PACKAGE => "mod",
        SymbolKind::CONSTANT => "const",
        SymbolKind::VARIABLE => "var",
        SymbolKind::FIELD | SymbolKind::PROPERTY => "field",
        SymbolKind::TYPE_PARAMETER => "type",
        _ => "sym",
    }
}

pub fn flatten_document_symbols(
    response: DocumentSymbolResponse,
    fallback_path: &Path,
) -> Vec<SymbolItem> {
    match response {
        DocumentSymbolResponse::Flat(list) => symbol_infos_to_items(list),
        DocumentSymbolResponse::Nested(tree) => {
            let mut out = Vec::new();
            collect_nested_symbols(&tree, None, fallback_path, &mut out);
            out
        }
    }
}

fn collect_nested_symbols(
    nodes: &[DocumentSymbol],
    parent: Option<&str>,
    path: &Path,
    out: &mut Vec<SymbolItem>,
) {
    for sym in nodes {
        out.push(SymbolItem {
            name: sym.name.clone(),
            kind: symbol_kind_label(sym.kind),
            container: parent.map(str::to_owned),
            path: path.to_path_buf(),
            line: sym.selection_range.start.line + 1,
            column: sym.selection_range.start.character + 1,
        });
        if let Some(children) = &sym.children {
            let next_parent = match parent {
                Some(p) => format!("{p}::{}", sym.name),
                None => sym.name.clone(),
            };
            collect_nested_symbols(children, Some(&next_parent), path, out);
        }
    }
}

fn symbol_infos_to_items(list: Vec<SymbolInformation>) -> Vec<SymbolItem> {
    list.into_iter()
        .filter_map(|info| {
            let path = uri_to_path(&info.location.uri)?;
            Some(SymbolItem {
                name: info.name,
                kind: symbol_kind_label(info.kind),
                container: info.container_name,
                path,
                line: info.location.range.start.line + 1,
                column: info.location.range.start.character + 1,
            })
        })
        .collect()
}

/// Filters and ranks symbol items by query against name and container.
pub fn filter_symbols<'a>(
    items: &'a [SymbolItem],
    query: &str,
    limit: usize,
) -> Vec<&'a SymbolItem> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return items.iter().take(limit).collect();
    }
    let mut scored: Vec<(i32, &'a SymbolItem)> = items
        .iter()
        .filter_map(|item| {
            let name = item.name.to_ascii_lowercase();
            let score = if name == q {
                1000
            } else if name.starts_with(&q) {
                800 - name.len() as i32
            } else if let Some(pos) = name.find(&q) {
                500 - pos as i32
            } else if item
                .container
                .as_deref()
                .is_some_and(|c| c.to_ascii_lowercase().contains(&q))
            {
                200
            } else {
                return None;
            };
            Some((score, item))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.line.cmp(&b.1.line)));
    scored
        .into_iter()
        .take(limit)
        .map(|(_, item)| item)
        .collect()
}

fn normalize_definitions(resp: GotoDefinitionResponse) -> Vec<LocationLink> {
    match resp {
        GotoDefinitionResponse::Scalar(loc) => vec![LocationLink {
            origin_selection_range: None,
            target_uri: loc.uri,
            target_range: loc.range,
            target_selection_range: loc.range,
        }],
        GotoDefinitionResponse::Array(locs) => locs
            .into_iter()
            .map(|loc| LocationLink {
                origin_selection_range: None,
                target_uri: loc.uri,
                target_range: loc.range,
                target_selection_range: loc.range,
            })
            .collect(),
        GotoDefinitionResponse::Link(links) => links,
    }
}

fn parse_publish_diagnostics(params: Option<&Value>) -> Option<DiagnosticUpdate> {
    let params = params?;
    let uri = params.get("uri")?.as_str()?;
    let path = uri_str_to_path(uri)?;
    let raw = params.get("diagnostics")?.clone();
    let lsp_diags: Vec<lsp_types::Diagnostic> = serde_json::from_value(raw).ok()?;
    let diagnostics = lsp_diags.into_iter().map(Diagnostic::from).collect();
    Some(DiagnosticUpdate { path, diagnostics })
}

pub fn write_rpc_message<W: Write>(writer: &mut W, value: &Value) -> std::io::Result<()> {
    let payload = serde_json::to_vec(value)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    write!(writer, "Content-Length: {}\r\n\r\n", payload.len())?;
    writer.write_all(&payload)?;
    writer.flush()
}

pub fn read_rpc_message<R: BufRead>(reader: &mut R) -> std::io::Result<Option<Value>> {
    let mut content_length: Option<usize> = None;
    let mut line = String::new();
    loop {
        line.clear();
        let read = reader.read_line(&mut line)?;
        if read == 0 {
            return Ok(None);
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((key, val)) = trimmed.split_once(':') {
            if key.eq_ignore_ascii_case("Content-Length") {
                content_length = val.trim().parse::<usize>().ok();
            }
        }
    }
    let Some(len) = content_length else {
        return Ok(None);
    };
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body)?;
    let value: Value = serde_json::from_slice(&body)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    Ok(Some(value))
}

/// Converts a filesystem path to an RFC 8089 `file://` URI string.
pub fn path_to_uri_string(path: &Path) -> String {
    let normalized = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut raw = normalized.to_string_lossy().replace('\\', "/");
    if let Some(stripped) = raw.strip_prefix("//?/") {
        raw = stripped.to_owned();
    }
    let mut encoded = String::with_capacity(raw.len() + 16);
    encoded.push_str("file://");
    if !raw.starts_with('/') {
        encoded.push('/');
    }
    for ch in raw.chars() {
        match ch {
            ' ' => encoded.push_str("%20"),
            '%' => encoded.push_str("%25"),
            '#' => encoded.push_str("%23"),
            '?' => encoded.push_str("%3F"),
            other => encoded.push(other),
        }
    }
    encoded
}

/// Converts a `file://` URI back into a local `PathBuf`.
pub fn uri_to_path(uri: &Uri) -> Option<PathBuf> {
    uri_str_to_path(uri.as_str())
}

pub fn uri_str_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let decoded = percent_decode(rest);
    #[cfg(windows)]
    {
        let trimmed = if decoded.starts_with('/') && decoded.as_bytes().get(2) == Some(&b':') {
            &decoded[1..]
        } else {
            decoded.as_str()
        };
        Some(PathBuf::from(trimmed.replace('/', "\\")))
    }
    #[cfg(not(windows))]
    {
        Some(PathBuf::from(decoded))
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::path::Path;

    use lsp_types::{
        DocumentSymbol, DocumentSymbolResponse, Position, Range, SymbolKind, TextEdit,
    };
    use serde_json::json;

    use super::{
        apply_text_edits, filter_symbols, flatten_document_symbols, path_to_uri_string,
        read_rpc_message, uri_str_to_path, write_rpc_message,
    };

    #[test]
    fn flattens_nested_document_symbols_and_filters() {
        #[allow(deprecated)]
        let tree = vec![DocumentSymbol {
            name: "Workspace".into(),
            detail: None,
            kind: SymbolKind::STRUCT,
            tags: None,
            deprecated: None,
            range: Range::new(Position::new(10, 0), Position::new(50, 1)),
            selection_range: Range::new(Position::new(10, 7), Position::new(10, 16)),
            children: Some(vec![DocumentSymbol {
                name: "render".into(),
                detail: None,
                kind: SymbolKind::METHOD,
                tags: None,
                deprecated: None,
                range: Range::new(Position::new(20, 4), Position::new(40, 5)),
                selection_range: Range::new(Position::new(20, 7), Position::new(20, 13)),
                children: None,
            }]),
        }];
        let items = flatten_document_symbols(
            DocumentSymbolResponse::Nested(tree),
            Path::new("src/main.rs"),
        );
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].kind, "struct");
        assert_eq!(items[1].name, "render");
        assert_eq!(items[1].container.as_deref(), Some("Workspace"));
        assert_eq!(items[1].line, 21);

        let hits = filter_symbols(&items, "ren", 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "render");
    }

    #[test]
    fn applies_multiple_lsp_text_edits_in_reverse_order() {
        let src = "fn old_name() {\n    old_name();\n}\n";
        let edits = vec![
            TextEdit {
                range: Range::new(Position::new(0, 3), Position::new(0, 11)),
                new_text: "new_name".into(),
            },
            TextEdit {
                range: Range::new(Position::new(1, 4), Position::new(1, 12)),
                new_text: "new_name".into(),
            },
        ];
        assert_eq!(
            apply_text_edits(src, &edits),
            "fn new_name() {\n    new_name();\n}\n"
        );
    }

    #[test]
    fn rpc_frame_round_trip() {
        let mut buf = Vec::new();
        let msg = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" });
        write_rpc_message(&mut buf, &msg).unwrap();
        let mut cursor = Cursor::new(buf);
        let parsed = read_rpc_message(&mut cursor).unwrap().unwrap();
        assert_eq!(parsed, msg);
    }

    #[test]
    fn file_uri_round_trip_with_spaces() {
        let uri = path_to_uri_string(Path::new(r"C:\Users\dev\VelumCode 2.0\app\src\main.rs"));
        assert!(uri.starts_with("file:///"));
        assert!(uri.contains("VelumCode%202.0"));
        let decoded = uri_str_to_path(&uri).unwrap();
        assert!(decoded.to_string_lossy().contains("VelumCode 2.0"));
        assert!(decoded.to_string_lossy().ends_with("main.rs"));
    }
}
