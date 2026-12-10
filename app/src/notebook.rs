//! Native GPUI `.ipynb` Jupyter Notebook editor and execution UI.
//!
//! Renders code cells (syntax-highlighted with Tree-sitter via `EditorState`),
//! Markdown cells (rendered with `TextView::markdown`, click-to-edit), and rich
//! inline outputs (stdout/stderr, `text/plain`, base64 `image/png` & `image/svg+xml`,
//! and Python tracebacks). Connects to either direct Jupyter Servers or
//! VS Code Extension Host kernel providers such as **Google Colab**.
use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use futures::channel::mpsc;
use futures::StreamExt as _;
use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Editor, EditorState, InputEvent, Textarea, TextareaState},
    text::TextView,
    v_flex, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::jupyter::{
    self, CellExecutionEvent, JupyterServerInfo, KernelSource, KernelState, MimeBundle,
    NotebookOutput,
};
use crate::markdown_style;
use crate::palette as c;
use crate::MONO;

/// Returns `true` when `path` is a Jupyter Notebook (`.ipynb`).
pub fn is_notebook_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("ipynb"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellKind {
    Code,
    Markdown,
    Raw,
}

impl CellKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Code => "code",
            Self::Markdown => "markdown",
            Self::Raw => "raw",
        }
    }

    pub fn from_nb_str(s: &str) -> Self {
        match s {
            "markdown" => Self::Markdown,
            "raw" => Self::Raw,
            _ => Self::Code,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Code => "Code",
            Self::Markdown => "Markdown",
            Self::Raw => "Raw",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotebookCellData {
    pub id: String,
    pub kind: CellKind,
    pub source: String,
    pub execution_count: Option<u64>,
    pub outputs: Vec<NotebookOutput>,
    pub metadata: Value,
}

#[derive(Clone, Debug)]
pub struct NotebookDoc {
    pub cells: Vec<NotebookCellData>,
    pub metadata: Value,
    pub nbformat: u32,
    pub nbformat_minor: u32,
}

impl Default for NotebookDoc {
    fn default() -> Self {
        Self {
            cells: vec![NotebookCellData {
                id: "cell-1".into(),
                kind: CellKind::Code,
                source: String::new(),
                execution_count: None,
                outputs: Vec::new(),
                metadata: json!({}),
            }],
            metadata: json!({
                "kernelspec": {
                    "display_name": "Python 3",
                    "language": "python",
                    "name": "python3",
                },
                "language_info": {
                    "name": "python",
                }
            }),
            nbformat: 4,
            nbformat_minor: 5,
        }
    }
}

impl NotebookDoc {
    pub fn language_id(&self) -> &'static str {
        let lang = self
            .metadata
            .get("kernelspec")
            .and_then(|k| k.get("language"))
            .and_then(Value::as_str)
            .or_else(|| {
                self.metadata
                    .get("language_info")
                    .and_then(|l| l.get("name"))
                    .and_then(Value::as_str)
            })
            .unwrap_or("python");
        match lang.to_ascii_lowercase().as_str() {
            "rust" => "rust",
            "typescript" => "typescript",
            "javascript" => "javascript",
            "go" => "go",
            "sql" => "sql",
            "bash" | "shell" => "bash",
            _ => "python",
        }
    }

    pub fn from_json_str(raw: &str) -> Result<Self, String> {
        let val: Value =
            serde_json::from_str(raw).map_err(|e| format!("Invalid .ipynb JSON: {e}"))?;
        let nbformat = val.get("nbformat").and_then(Value::as_u64).unwrap_or(4) as u32;
        let nbformat_minor = val
            .get("nbformat_minor")
            .and_then(Value::as_u64)
            .unwrap_or(5) as u32;
        let metadata = val.get("metadata").cloned().unwrap_or_else(|| json!({}));
        let raw_cells = val
            .get("cells")
            .and_then(Value::as_array)
            .ok_or_else(|| "Notebook JSON is missing top-level `cells` array.".to_owned())?;
        let mut cells = Vec::with_capacity(raw_cells.len());
        for (ix, cell_val) in raw_cells.iter().enumerate() {
            let kind = cell_val
                .get("cell_type")
                .and_then(Value::as_str)
                .map(CellKind::from_nb_str)
                .unwrap_or(CellKind::Code);
            let id = cell_val
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| format!("cell-{}", ix + 1));
            let source = cell_val
                .get("source")
                .map(jupyter::join_json_text)
                .unwrap_or_default()
                .replace("\r\n", "\n");
            let execution_count = cell_val.get("execution_count").and_then(Value::as_u64);
            let outputs = cell_val
                .get("outputs")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(parse_nb_output).collect())
                .unwrap_or_default();
            let cell_meta = cell_val
                .get("metadata")
                .cloned()
                .unwrap_or_else(|| json!({}));
            cells.push(NotebookCellData {
                id,
                kind,
                source,
                execution_count,
                outputs,
                metadata: cell_meta,
            });
        }
        Ok(Self {
            cells,
            metadata,
            nbformat,
            nbformat_minor,
        })
    }

    pub fn to_json_pretty(&self) -> Result<String, String> {
        let cells: Vec<Value> = self
            .cells
            .iter()
            .map(|cell| {
                let mut obj = Map::new();
                obj.insert("id".into(), Value::String(cell.id.clone()));
                obj.insert("cell_type".into(), Value::String(cell.kind.as_str().into()));
                obj.insert("metadata".into(), cell.metadata.clone());
                obj.insert("source".into(), split_nb_lines(&cell.source));
                if cell.kind == CellKind::Code {
                    obj.insert(
                        "execution_count".into(),
                        cell.execution_count.map_or(Value::Null, Value::from),
                    );
                    obj.insert(
                        "outputs".into(),
                        Value::Array(cell.outputs.iter().map(serialize_nb_output).collect()),
                    );
                }
                Value::Object(obj)
            })
            .collect();
        let root = json!({
            "cells": cells,
            "metadata": self.metadata,
            "nbformat": self.nbformat,
            "nbformat_minor": self.nbformat_minor,
        });
        serde_json::to_string_pretty(&root)
            .map(|mut s| {
                s.push('\n');
                s
            })
            .map_err(|e| format!("Failed to serialize notebook: {e}"))
    }
}

fn split_nb_lines(text: &str) -> Value {
    if text.is_empty() {
        return Value::Array(Vec::new());
    }
    let parts: Vec<&str> = text.split('\n').collect();
    let last = parts.len().saturating_sub(1);
    let arr: Vec<Value> = parts
        .into_iter()
        .enumerate()
        .map(|(i, line)| {
            if i < last {
                Value::String(format!("{line}\n"))
            } else {
                Value::String(line.to_owned())
            }
        })
        .collect();
    Value::Array(arr)
}

fn parse_nb_output(val: &Value) -> Option<NotebookOutput> {
    let kind = val.get("output_type")?.as_str()?;
    match kind {
        "stream" => Some(NotebookOutput::Stream {
            name: val
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("stdout")
                .to_owned(),
            text: val
                .get("text")
                .map(jupyter::join_json_text)
                .unwrap_or_default(),
        }),
        "execute_result" => Some(NotebookOutput::ExecuteResult {
            data: val
                .get("data")
                .map(jupyter::parse_mime_bundle)
                .unwrap_or_default(),
            execution_count: val.get("execution_count").and_then(Value::as_u64),
        }),
        "display_data" => Some(NotebookOutput::DisplayData {
            data: val
                .get("data")
                .map(jupyter::parse_mime_bundle)
                .unwrap_or_default(),
        }),
        "error" => Some(NotebookOutput::Error {
            ename: val
                .get("ename")
                .and_then(Value::as_str)
                .unwrap_or("Error")
                .to_owned(),
            evalue: val
                .get("evalue")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            traceback: val
                .get("traceback")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
        }),
        _ => None,
    }
}

fn serialize_mime_bundle(bundle: &MimeBundle) -> Value {
    let mut map = bundle.extra.clone();
    if let Some(t) = &bundle.text_plain {
        map.insert("text/plain".into(), split_nb_lines(t));
    }
    if let Some(h) = &bundle.text_html {
        map.insert("text/html".into(), split_nb_lines(h));
    }
    if let Some(png) = &bundle.image_png {
        map.insert("image/png".into(), Value::String(png.clone()));
    }
    if let Some(svg) = &bundle.image_svg {
        map.insert("image/svg+xml".into(), split_nb_lines(svg));
    }
    Value::Object(map)
}

/// Converts HTML outputs (such as Pandas DataFrames) into clean readable text/tabular rows.
pub fn html_to_readable_text(html: &str) -> String {
    let mut stripped = String::with_capacity(html.len());
    let mut in_tag = false;
    let mut tag_buf = String::new();
    let mut skip_depth = 0usize;
    for ch in html.chars() {
        if ch == '<' {
            in_tag = true;
            tag_buf.clear();
            continue;
        }
        if ch == '>' && in_tag {
            in_tag = false;
            let tag = tag_buf.trim().to_ascii_lowercase();
            let name = tag.split_whitespace().next().unwrap_or_default();
            if name == "style" || name == "script" {
                skip_depth += 1;
            } else if name == "/style" || name == "/script" {
                skip_depth = skip_depth.saturating_sub(1);
            } else if skip_depth == 0 {
                match name {
                    "br" | "br/" | "/p" | "/div" | "/tr" | "/li" | "/h1" | "/h2" | "/h3" => {
                        if !stripped.ends_with('\n') {
                            stripped.push('\n');
                        }
                    }
                    "/td" | "/th" => stripped.push('\t'),
                    _ => {}
                }
            }
            continue;
        }
        if in_tag {
            tag_buf.push(ch);
        } else if skip_depth == 0 {
            stripped.push(ch);
        }
    }
    let decoded = stripped
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'");
    decoded
        .lines()
        .map(|l| {
            l.split('\t')
                .map(str::trim)
                .filter(|col| !col.is_empty())
                .collect::<Vec<_>>()
                .join("  |  ")
        })
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn serialize_nb_output(out: &NotebookOutput) -> Value {
    match out {
        NotebookOutput::Stream { name, text } => json!({
            "output_type": "stream",
            "name": name,
            "text": split_nb_lines(text),
        }),
        NotebookOutput::ExecuteResult {
            data,
            execution_count,
        } => json!({
            "output_type": "execute_result",
            "execution_count": execution_count,
            "data": serialize_mime_bundle(data),
            "metadata": {},
        }),
        NotebookOutput::DisplayData { data } => json!({
            "output_type": "display_data",
            "data": serialize_mime_bundle(data),
            "metadata": {},
        }),
        NotebookOutput::Error {
            ename,
            evalue,
            traceback,
        } => json!({
            "output_type": "error",
            "ename": ename,
            "evalue": evalue,
            "traceback": traceback,
        }),
    }
}

/// Strips ANSI CSI/OSC escape codes from kernel stdout/tracebacks for clean display.
pub fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            if let Some(&next) = chars.peek() {
                if next == '[' {
                    chars.next();
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                    continue;
                } else if next == ']' {
                    chars.next();
                    for c in chars.by_ref() {
                        if c == '\x07' {
                            break;
                        }
                    }
                    continue;
                }
            }
            continue;
        }
        out.push(ch);
    }
    out
}

/// Decodes standard base64 (ignoring ASCII whitespace) for inline PNG outputs.
pub fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u8;
    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            break;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        buf = (buf << 6) | (val as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    Some(out)
}

fn cache_output_image(ext: &str, bytes: &[u8]) -> Option<PathBuf> {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = format!("{:x}", hasher.finalize());
    let dir = std::env::temp_dir().join("velum-nb-outputs");
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(format!("{digest}.{ext}"));
    if !path.is_file() {
        std::fs::write(&path, bytes).ok()?;
    }
    Some(path)
}

#[derive(Clone)]
struct RenderedOutput {
    raw: NotebookOutput,
    image_path: Option<PathBuf>,
    clean_stream: Option<String>,
}

impl RenderedOutput {
    fn from_output(raw: NotebookOutput) -> Self {
        let clean_stream = match &raw {
            NotebookOutput::Stream { text, .. } => Some(strip_ansi(text)),
            _ => None,
        };
        let image_path = match &raw {
            NotebookOutput::ExecuteResult { data, .. } | NotebookOutput::DisplayData { data } => {
                if let Some(png) = &data.image_png {
                    decode_base64(png).and_then(|bytes| cache_output_image("png", &bytes))
                } else if let Some(svg) = &data.image_svg {
                    cache_output_image("svg", svg.as_bytes())
                } else {
                    None
                }
            }
            _ => None,
        };
        Self {
            raw,
            image_path,
            clean_stream,
        }
    }

    fn try_append_stream(&mut self, stream_name: &str, extra: &str) -> bool {
        if let NotebookOutput::Stream { name, text } = &mut self.raw {
            if name == stream_name {
                text.push_str(extra);
                self.clean_stream = Some(strip_ansi(text));
                return true;
            }
        }
        false
    }
}

pub enum NotebookEvent {
    OpenRawJson(PathBuf),
    RequestKernelPicker,
    ExecuteViaExtension {
        server: JupyterServerInfo,
        cell_id: String,
        code: String,
    },
    RestartViaExtension(JupyterServerInfo),
    InterruptViaExtension(JupyterServerInfo),
    Saved(PathBuf),
    Notice {
        text: String,
        error: bool,
    },
}

impl EventEmitter<NotebookEvent> for NotebookPanel {}

struct CellView {
    id: String,
    kind: CellKind,
    editor: Entity<EditorState>,
    execution_count: Option<u64>,
    running: bool,
    editing_markdown: bool,
    outputs: Vec<RenderedOutput>,
    metadata: Value,
    _sub: Subscription,
}

pub struct NotebookPanel {
    path: Option<PathBuf>,
    metadata: Value,
    nbformat: u32,
    nbformat_minor: u32,
    language_id: &'static str,
    cells: Vec<CellView>,
    active_cell: Option<usize>,
    dirty: bool,
    edit_revision: u64,
    font_size: f32,
    next_cell_seq: u64,
    active_server: Option<JupyterServerInfo>,
    active_kernel_id: Option<String>,
    kernel_state: KernelState,
    connect_bar_open: bool,
    url_input: Entity<TextareaState>,
    run_queue: VecDeque<String>,
    banner: Option<(String, bool)>,
    _url_sub: Subscription,
}

impl Drop for NotebookPanel {
    fn drop(&mut self) {
        if let (Some(server), Some(kernel_id)) =
            (self.active_server.take(), self.active_kernel_id.take())
        {
            if matches!(server.source, KernelSource::Direct) {
                std::thread::spawn(move || {
                    let _ = jupyter::delete_kernel_http(
                        &server.base_url,
                        &server.token,
                        &server.headers,
                        &kernel_id,
                    );
                });
            }
        }
    }
}

impl NotebookPanel {
    pub fn new(font_size: f32, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let url_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 1)
                .placeholder("http://127.0.0.1:8888/?token=… — Enter to connect")
        });
        let url_sub = cx.subscribe_in(&url_input, window, |this, _, event: &InputEvent, _, cx| {
            if let InputEvent::PressEnter { shift: false, .. } = event {
                this.connect_direct_from_input(cx);
            }
        });
        Self {
            path: None,
            metadata: json!({}),
            nbformat: 4,
            nbformat_minor: 5,
            language_id: "python",
            cells: Vec::new(),
            active_cell: None,
            dirty: false,
            edit_revision: 0,
            font_size: font_size.clamp(9., 28.),
            next_cell_seq: 1,
            active_server: None,
            active_kernel_id: None,
            kernel_state: KernelState::Disconnected,
            connect_bar_open: false,
            url_input,
            run_queue: VecDeque::new(),
            banner: None,
            _url_sub: url_sub,
        }
    }

    pub fn current_path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn active_server_label(&self) -> Option<String> {
        self.active_server.as_ref().map(|s| s.label.clone())
    }

    pub fn kernel_state(&self) -> KernelState {
        self.kernel_state
    }

    pub fn disconnect_kernel(&mut self, cx: &mut Context<Self>) {
        self.run_queue.clear();
        for cell in &mut self.cells {
            cell.running = false;
        }
        if let (Some(server), Some(kernel_id)) =
            (self.active_server.take(), self.active_kernel_id.take())
        {
            if matches!(server.source, KernelSource::Direct) {
                std::thread::spawn(move || {
                    let _ = jupyter::delete_kernel_http(
                        &server.base_url,
                        &server.token,
                        &server.headers,
                        &kernel_id,
                    );
                });
            }
        }
        self.kernel_state = KernelState::Disconnected;
        cx.notify();
    }

    pub fn connect_direct_url(&mut self, raw: String, cx: &mut Context<Self>) {
        self.connect_direct_url_inner(raw, cx);
    }

    pub fn set_font_size(&mut self, size: f32, cx: &mut Context<Self>) {
        let clamped = size.clamp(9., 28.);
        if (self.font_size - clamped).abs() > 0.01 {
            self.font_size = clamped;
            cx.notify();
        }
    }

    pub fn set_extension_server(&mut self, server: JupyterServerInfo, cx: &mut Context<Self>) {
        if let (Some(prev), Some(kid)) = (self.active_server.take(), self.active_kernel_id.take()) {
            if matches!(prev.source, KernelSource::Direct) {
                std::thread::spawn(move || {
                    let _ = jupyter::delete_kernel_http(
                        &prev.base_url,
                        &prev.token,
                        &prev.headers,
                        &kid,
                    );
                });
            }
        }
        self.active_server = Some(server);
        self.active_kernel_id = None;
        self.kernel_state = KernelState::Idle;
        self.connect_bar_open = false;
        self.banner = None;
        cx.notify();
    }

    pub fn apply_extension_event(
        &mut self,
        cell_id: &str,
        event: CellExecutionEvent,
        cx: &mut Context<Self>,
    ) {
        self.apply_cell_event(cell_id, event, cx);
    }

    pub fn open_file(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let raw = match std::fs::read_to_string(&path) {
            Ok(s) => s,
            Err(err) => {
                self.banner = Some((format!("Couldn't open {}: {err}", path.display()), true));
                cx.notify();
                return;
            }
        };
        let doc = if raw.trim().is_empty() {
            NotebookDoc::default()
        } else {
            match NotebookDoc::from_json_str(&raw) {
                Ok(doc) => doc,
                Err(err) => {
                    self.banner = Some((err, true));
                    cx.notify();
                    return;
                }
            }
        };
        self.path = Some(path);
        self.language_id = doc.language_id();
        self.metadata = doc.metadata;
        self.nbformat = doc.nbformat;
        self.nbformat_minor = doc.nbformat_minor;
        self.run_queue.clear();
        self.cells.clear();
        let max_existing = doc
            .cells
            .iter()
            .filter_map(|c| c.id.strip_prefix("cell-").and_then(|n| n.parse::<u64>().ok()))
            .max()
            .unwrap_or(0);
        self.next_cell_seq = max_existing.max(doc.cells.len() as u64) + 1;
        for cell in doc.cells {
            let view = self.build_cell_view(cell, window, cx);
            self.cells.push(view);
        }
        if self.active_server.is_some() {
            self.kernel_state = KernelState::Idle;
        }
        self.active_cell = (!self.cells.is_empty()).then_some(0);
        self.dirty = false;
        self.edit_revision = self.edit_revision.wrapping_add(1);
        self.banner = None;
        cx.notify();
    }

    fn build_cell_view(
        &self,
        cell: NotebookCellData,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CellView {
        let lang = match cell.kind {
            CellKind::Code => self.language_id,
            CellKind::Markdown => "markdown",
            CellKind::Raw => "plain",
        };
        let source = cell.source;
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language(lang)
                .default_value(source)
                .line_number(true)
                .auto_close(true)
                .smart_indent(true)
                .soft_wrap(cell.kind != CellKind::Code)
        });
        let sub = cx.subscribe(&editor, |this, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                this.dirty = true;
                this.edit_revision = this.edit_revision.wrapping_add(1);
                cx.notify();
            }
        });
        let editing_markdown =
            cell.kind == CellKind::Markdown && editor.read(cx).value().trim().is_empty();
        CellView {
            id: cell.id,
            kind: cell.kind,
            editor,
            execution_count: cell.execution_count,
            running: false,
            editing_markdown,
            outputs: cell
                .outputs
                .into_iter()
                .map(RenderedOutput::from_output)
                .collect(),
            metadata: cell.metadata,
            _sub: sub,
        }
    }

    fn snapshot_doc(&self, cx: &App) -> NotebookDoc {
        let cells = self
            .cells
            .iter()
            .map(|c| NotebookCellData {
                id: c.id.clone(),
                kind: c.kind,
                source: c.editor.read(cx).value().to_string(),
                execution_count: c.execution_count,
                outputs: c.outputs.iter().map(|o| o.raw.clone()).collect(),
                metadata: c.metadata.clone(),
            })
            .collect();
        NotebookDoc {
            cells,
            metadata: self.metadata.clone(),
            nbformat: self.nbformat,
            nbformat_minor: self.nbformat_minor,
        }
    }

    pub fn save(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.path.clone() else {
            return;
        };
        let doc = self.snapshot_doc(cx);
        let save_rev = self.edit_revision;
        let payload = match doc.to_json_pretty() {
            Ok(p) => p,
            Err(err) => {
                self.banner = Some((err, true));
                cx.notify();
                return;
            }
        };
        let (tx, rx) = futures::channel::oneshot::channel();
        let target = path.clone();
        std::thread::spawn(move || {
            let tmp = target.with_extension(format!("ipynb.{}.tmp", std::process::id()));
            let res = std::fs::write(&tmp, payload.as_bytes())
                .and_then(|()| {
                    if let Err(rename_err) = std::fs::rename(&tmp, &target) {
                        let _ = std::fs::remove_file(&tmp);
                        std::fs::write(&target, payload.as_bytes()).map_err(|_| rename_err)
                    } else {
                        Ok(())
                    }
                })
                .map_err(|e| format!("Failed to save {}: {e}", target.display()));
            let _ = tx.send(res);
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| match res {
                Ok(()) => {
                    if this.edit_revision == save_rev {
                        this.dirty = false;
                    }
                    this.banner = None;
                    cx.emit(NotebookEvent::Saved(path));
                    cx.notify();
                }
                Err(err) => {
                    this.banner = Some((err.clone(), true));
                    cx.emit(NotebookEvent::Notice {
                        text: err,
                        error: true,
                    });
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn add_cell(&mut self, kind: CellKind, window: &mut Window, cx: &mut Context<Self>) {
        let id = format!("cell-{}", self.next_cell_seq);
        self.next_cell_seq += 1;
        let data = NotebookCellData {
            id,
            kind,
            source: String::new(),
            execution_count: None,
            outputs: Vec::new(),
            metadata: json!({}),
        };
        let view = self.build_cell_view(data, window, cx);
        let insert_at = self
            .active_cell
            .map(|ix| (ix + 1).min(self.cells.len()))
            .unwrap_or(self.cells.len());
        self.cells.insert(insert_at, view);
        self.active_cell = Some(insert_at);
        self.cells[insert_at]
            .editor
            .update(cx, |s, cx| s.focus(window, cx));
        self.dirty = true;
        cx.notify();
    }

    fn delete_cell(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix >= self.cells.len() {
            return;
        }
        self.cells.remove(ix);
        self.active_cell = if self.cells.is_empty() {
            None
        } else {
            Some(ix.min(self.cells.len() - 1))
        };
        self.dirty = true;
        cx.notify();
    }

    fn move_cell(&mut self, ix: usize, delta: isize, cx: &mut Context<Self>) {
        let target = ix as isize + delta;
        if ix >= self.cells.len() || target < 0 || target >= self.cells.len() as isize {
            return;
        }
        let target = target as usize;
        self.cells.swap(ix, target);
        self.active_cell = Some(target);
        self.dirty = true;
        cx.notify();
    }

    fn clear_all_outputs(&mut self, cx: &mut Context<Self>) {
        for cell in &mut self.cells {
            cell.outputs.clear();
            cell.execution_count = None;
        }
        self.dirty = true;
        cx.notify();
    }

    fn connect_direct_from_input(&mut self, cx: &mut Context<Self>) {
        let raw = self.url_input.read(cx).value().trim().to_owned();
        self.connect_direct_url_inner(raw, cx);
    }

    fn connect_direct_url_inner(&mut self, raw: String, cx: &mut Context<Self>) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        let (base_url, token) = jupyter::normalize_jupyter_url(trimmed);
        self.kernel_state = KernelState::Connecting;
        self.banner = None;
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        let url_clone = base_url.clone();
        let tok_clone = token.clone();
        std::thread::spawn(move || {
            let specs = jupyter::fetch_kernelspecs_http(&url_clone, &tok_clone, &[]);
            let preferred = specs
                .as_ref()
                .ok()
                .and_then(|list| list.first())
                .map(|s| s.name.clone());
            let started =
                jupyter::start_kernel_http(&url_clone, &tok_clone, &[], preferred.as_deref());
            let _ = tx.send((specs, started));
        });
        cx.spawn(async move |this, cx| {
            let Ok((specs_res, kernel_res)) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| match kernel_res {
                Ok(kernel_id) => {
                    let display = specs_res
                        .ok()
                        .and_then(|list| list.into_iter().next())
                        .map(|s| format!("{} ({base_url})", s.display_name))
                        .unwrap_or_else(|| format!("Jupyter ({base_url})"));
                    this.active_server = Some(JupyterServerInfo {
                        label: display,
                        base_url,
                        token,
                        headers: Vec::new(),
                        source: KernelSource::Direct,
                    });
                    this.active_kernel_id = Some(kernel_id);
                    this.kernel_state = KernelState::Idle;
                    this.connect_bar_open = false;
                    this.banner = None;
                    cx.notify();
                }
                Err(err) => {
                    this.kernel_state = KernelState::Error;
                    this.banner = Some((err, true));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn run_cell(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(cell) = self.cells.get_mut(ix) else {
            return;
        };
        if cell.kind == CellKind::Markdown {
            cell.editing_markdown = false;
            cx.notify();
            return;
        }
        if cell.kind != CellKind::Code {
            return;
        }
        let Some(server) = self.active_server.clone() else {
            self.banner = Some((
                "No kernel connected. Click Select Kernel (Google Colab or Jupyter URL) first."
                    .into(),
                false,
            ));
            cx.emit(NotebookEvent::RequestKernelPicker);
            cx.notify();
            return;
        };
        let cell_id = cell.id.clone();
        let code = cell.editor.read(cx).value().to_string();
        cell.outputs.clear();
        cell.running = true;
        self.kernel_state = KernelState::Busy;
        self.dirty = true;
        cx.notify();

        match &server.source {
            KernelSource::Extension { .. } => {
                cx.emit(NotebookEvent::ExecuteViaExtension {
                    server,
                    cell_id,
                    code,
                });
            }
            KernelSource::Direct => {
                let Some(kernel_id) = self.active_kernel_id.clone() else {
                    self.apply_cell_event(
                        &cell_id,
                        CellExecutionEvent::Finished {
                            ok: false,
                            error: Some("Direct Jupyter kernel ID is missing; reconnect.".into()),
                        },
                        cx,
                    );
                    return;
                };
                let (tx, mut rx) = mpsc::unbounded();
                std::thread::spawn(move || {
                    jupyter::execute_direct_ws(
                        &server.base_url,
                        &server.token,
                        &server.headers,
                        &kernel_id,
                        &code,
                        |ev| {
                            let _ = tx.unbounded_send(ev);
                        },
                    );
                });
                cx.spawn(async move |this, cx| {
                    while let Some(ev) = rx.next().await {
                        let alive = this.update(cx, |this, cx| {
                            this.apply_cell_event(&cell_id, ev, cx);
                        });
                        if alive.is_err() {
                            break;
                        }
                    }
                })
                .detach();
            }
        }
    }

    fn run_all_cells(&mut self, cx: &mut Context<Self>) {
        if self.active_server.is_none() {
            cx.emit(NotebookEvent::RequestKernelPicker);
            return;
        }
        self.run_queue.clear();
        for cell in &self.cells {
            if cell.kind == CellKind::Code {
                self.run_queue.push_back(cell.id.clone());
            }
        }
        self.run_next_queued(cx);
    }

    fn run_next_queued(&mut self, cx: &mut Context<Self>) {
        while let Some(next_id) = self.run_queue.pop_front() {
            if let Some(ix) = self.cells.iter().position(|c| c.id == next_id) {
                self.run_cell(ix, cx);
                return;
            }
        }
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key != "enter" {
            return;
        }
        let m = event.keystroke.modifiers;
        let run_advance = m.shift && !m.control && !m.alt;
        let run_in_place = m.control && !m.shift && !m.alt;
        let run_insert = m.alt && !m.control && !m.shift;
        if !run_advance && !run_in_place && !run_insert {
            return;
        }
        let Some(ix) = self.active_cell else {
            return;
        };
        if ix >= self.cells.len() {
            return;
        }
        if self.cells[ix].kind == CellKind::Markdown {
            self.cells[ix].editing_markdown = false;
        } else {
            self.run_cell(ix, cx);
        }
        if run_insert {
            self.add_cell(CellKind::Code, window, cx);
        } else if run_advance {
            if ix + 1 < self.cells.len() {
                self.active_cell = Some(ix + 1);
                if self.cells[ix + 1].kind == CellKind::Code {
                    self.cells[ix + 1]
                        .editor
                        .update(cx, |s, cx| s.focus(window, cx));
                }
            } else {
                self.add_cell(CellKind::Code, window, cx);
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn interrupt_kernel(&mut self, cx: &mut Context<Self>) {
        self.run_queue.clear();
        let Some(server) = self.active_server.clone() else {
            return;
        };
        match &server.source {
            KernelSource::Extension { .. } => {
                cx.emit(NotebookEvent::InterruptViaExtension(server));
            }
            KernelSource::Direct => {
                let Some(kernel_id) = self.active_kernel_id.clone() else {
                    return;
                };
                std::thread::spawn(move || {
                    let _ = jupyter::interrupt_kernel_http(
                        &server.base_url,
                        &server.token,
                        &server.headers,
                        &kernel_id,
                    );
                });
            }
        }
    }

    fn restart_kernel(&mut self, cx: &mut Context<Self>) {
        self.run_queue.clear();
        for cell in &mut self.cells {
            cell.running = false;
        }
        let Some(server) = self.active_server.clone() else {
            return;
        };
        match &server.source {
            KernelSource::Extension { .. } => {
                cx.emit(NotebookEvent::RestartViaExtension(server));
            }
            KernelSource::Direct => {
                let Some(kernel_id) = self.active_kernel_id.clone() else {
                    return;
                };
                let (tx, rx) = futures::channel::oneshot::channel();
                std::thread::spawn(move || {
                    let res = jupyter::restart_kernel_http(
                        &server.base_url,
                        &server.token,
                        &server.headers,
                        &kernel_id,
                    );
                    let _ = tx.send(res);
                });
                cx.spawn(async move |this, cx| {
                    let Ok(res) = rx.await else {
                        return;
                    };
                    let _ = this.update(cx, |this, cx| {
                        match res {
                            Ok(()) => {
                                this.kernel_state = KernelState::Idle;
                                this.banner = Some(("Kernel restarted.".into(), false));
                            }
                            Err(err) => {
                                this.banner = Some((err, true));
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
        }
    }

    fn apply_cell_event(
        &mut self,
        cell_id: &str,
        event: CellExecutionEvent,
        cx: &mut Context<Self>,
    ) {
        let mut advance_queue = false;
        if let Some(cell) = self.cells.iter_mut().find(|c| c.id == cell_id) {
            match event {
                CellExecutionEvent::ExecutionCount(count) => {
                    cell.execution_count = Some(count);
                }
                CellExecutionEvent::Output(output) => {
                    if let NotebookOutput::ExecuteResult {
                        execution_count: Some(count),
                        ..
                    } = &output
                    {
                        cell.execution_count = Some(*count);
                    }
                    let merged = match &output {
                        NotebookOutput::Stream { name, text } => cell
                            .outputs
                            .last_mut()
                            .is_some_and(|last| last.try_append_stream(name, text)),
                        _ => false,
                    };
                    if !merged {
                        cell.outputs.push(RenderedOutput::from_output(output));
                    }
                    self.dirty = true;
                    self.edit_revision = self.edit_revision.wrapping_add(1);
                }
                CellExecutionEvent::Finished { ok, error } => {
                    cell.running = false;
                    if let Some(err) = error {
                        self.run_queue.clear();
                        cell.outputs
                            .push(RenderedOutput::from_output(NotebookOutput::Error {
                                ename: "ExecutionError".into(),
                                evalue: err.clone(),
                                traceback: Vec::new(),
                            }));
                        self.banner = Some((err, true));
                    } else if !ok {
                        self.run_queue.clear();
                        self.kernel_state = KernelState::Idle;
                    } else {
                        advance_queue = true;
                    }
                }
            }
        }
        if advance_queue && !self.run_queue.is_empty() {
            self.run_next_queued(cx);
        } else if !self.cells.iter().any(|c| c.running) && self.active_server.is_some() {
            self.kernel_state = KernelState::Idle;
        }
        cx.notify();
    }

    fn render_output(&self, cell_ix: usize, out_ix: usize, out: &RenderedOutput) -> AnyElement {
        let scroll_id = ("nb-out-scroll", cell_ix * 1000 + out_ix);
        match &out.raw {
            NotebookOutput::Stream { name, text } => {
                let is_err = name == "stderr";
                let clean = out
                    .clean_stream
                    .clone()
                    .unwrap_or_else(|| strip_ansi(text));
                div()
                    .id(scroll_id)
                    .w_full()
                    .max_h(px(280.))
                    .overflow_y_scroll()
                    .px_2p5()
                    .py_1()
                    .rounded_sm()
                    .bg(if is_err {
                        c::red().opacity(0.08)
                    } else {
                        c::bg()
                    })
                    .font_family(MONO)
                    .text_xs()
                    .text_color(if is_err { c::red() } else { c::text_muted() })
                    .child(clean)
                    .into_any_element()
            }
            NotebookOutput::ExecuteResult { data, .. } | NotebookOutput::DisplayData { data } => {
                let mut box_el = v_flex().gap_1p5().w_full();
                if let Some(path) = &out.image_path {
                    box_el = box_el.child(
                        div().p_2().rounded_sm().bg(rgb(0xffffff)).child(
                            img(path.clone())
                                .max_w(px(640.))
                                .max_h(px(420.))
                                .object_fit(ObjectFit::Contain),
                        ),
                    );
                }
                let html_text = data
                    .text_html
                    .as_deref()
                    .map(html_to_readable_text)
                    .filter(|s| !s.is_empty());
                if out.image_path.is_none() {
                    if let Some(rendered_html) = html_text {
                        box_el = box_el.child(
                            div()
                                .id(scroll_id)
                                .max_h(px(280.))
                                .overflow_y_scroll()
                                .px_2p5()
                                .py_1p5()
                                .rounded_sm()
                                .bg(c::bg())
                                .font_family(MONO)
                                .text_xs()
                                .text_color(c::text())
                                .child(rendered_html),
                        );
                    } else if let Some(plain) = &data.text_plain {
                        box_el = box_el.child(
                            div()
                                .id(scroll_id)
                                .max_h(px(280.))
                                .overflow_y_scroll()
                                .px_2p5()
                                .py_1()
                                .rounded_sm()
                                .bg(c::bg())
                                .font_family(MONO)
                                .text_xs()
                                .text_color(c::text())
                                .child(strip_ansi(plain)),
                        );
                    }
                }
                box_el.into_any_element()
            }
            NotebookOutput::Error {
                ename,
                evalue,
                traceback,
            } => {
                let body = if traceback.is_empty() {
                    format!("{ename}: {evalue}")
                } else {
                    strip_ansi(&traceback.join("\n"))
                };
                div()
                    .id(scroll_id)
                    .w_full()
                    .max_h(px(280.))
                    .overflow_y_scroll()
                    .px_2p5()
                    .py_1p5()
                    .rounded_sm()
                    .border_1()
                    .border_color(c::red())
                    .bg(c::red().opacity(0.08))
                    .font_family(MONO)
                    .text_xs()
                    .text_color(c::red())
                    .child(body)
                    .into_any_element()
            }
        }
    }
}

impl Render for NotebookPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = self
            .path
            .as_ref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("Untitled.ipynb")
            .to_owned();
        let kernel_label = self
            .active_server
            .as_ref()
            .map(|s| s.label.clone())
            .unwrap_or_else(|| "Select Kernel (Colab / Jupyter)".into());
        let kernel_dot = match &self.kernel_state {
            KernelState::Idle => c::green(),
            KernelState::Busy | KernelState::Connecting => c::yellow(),
            KernelState::Error => c::red(),
            KernelState::Disconnected => c::text_placeholder(),
        };
        let md_style = markdown_style(cx);
        let cell_count = self.cells.len();

        v_flex()
            .size_full()
            .bg(c::editor_dark())
            .capture_key_down(cx.listener(Self::handle_key_down))
            .child(
                h_flex()
                    .h(px(36.))
                    .flex_none()
                    .px_3()
                    .gap_1p5()
                    .bg(c::surface())
                    .border_b_1()
                    .border_color(c::border())
                    .text_xs()
                    .child(
                        Icon::new(IconName::BookOpen)
                            .xsmall()
                            .text_color(c::accent()),
                    )
                    .child(
                        div()
                            .font_semibold()
                            .text_color(c::text())
                            .child(if self.dirty {
                                format!("{title} •")
                            } else {
                                title
                            }),
                    )
                    .child(div().w(px(8.)))
                    .child(
                        Button::new("nb-run-all")
                            .ghost()
                            .xsmall()
                            .icon(IconName::ChevronRight)
                            .label("Run All")
                            .on_click(cx.listener(|this, _, _, cx| this.run_all_cells(cx))),
                    )
                    .child(
                        Button::new("nb-add-code")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Plus)
                            .label("Code")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.add_cell(CellKind::Code, window, cx);
                            })),
                    )
                    .child(
                        Button::new("nb-add-md")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Plus)
                            .label("Markdown")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.add_cell(CellKind::Markdown, window, cx);
                            })),
                    )
                    .child(
                        Button::new("nb-clear-outputs")
                            .ghost()
                            .xsmall()
                            .label("Clear Outputs")
                            .on_click(cx.listener(|this, _, _, cx| this.clear_all_outputs(cx))),
                    )
                    .child(
                        Button::new("nb-interrupt")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Square)
                            .tooltip("Interrupt Kernel")
                            .disabled(self.active_server.is_none())
                            .on_click(cx.listener(|this, _, _, cx| this.interrupt_kernel(cx))),
                    )
                    .child(
                        Button::new("nb-restart")
                            .ghost()
                            .xsmall()
                            .icon(IconName::RefreshCw)
                            .tooltip("Restart Kernel")
                            .disabled(self.active_server.is_none())
                            .on_click(cx.listener(|this, _, _, cx| this.restart_kernel(cx))),
                    )
                    .child(div().flex_1())
                    .child(
                        h_flex()
                            .id("nb-kernel-pill")
                            .px_2()
                            .h(px(24.))
                            .gap_1p5()
                            .rounded_md()
                            .bg(c::element())
                            .cursor_pointer()
                            .hover(|s| s.bg(c::element_hover()))
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(NotebookEvent::RequestKernelPicker);
                            }))
                            .child(div().size(px(7.)).rounded_full().bg(kernel_dot))
                            .child(Icon::new(IconName::Cpu).xsmall().text_color(c::accent()))
                            .child(
                                div()
                                    .max_w(px(240.))
                                    .truncate()
                                    .text_color(c::text())
                                    .child(kernel_label),
                            )
                            .child(
                                div()
                                    .text_color(c::text_placeholder())
                                    .child(self.kernel_state.label()),
                            ),
                    )
                    .child(
                        Button::new("nb-direct-url")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Globe)
                            .tooltip("Connect to Direct Jupyter URL")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.connect_bar_open = !this.connect_bar_open;
                                if this.connect_bar_open {
                                    this.url_input.update(cx, |s, cx| s.focus(window, cx));
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("nb-save")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Check)
                            .tooltip("Save Notebook (Ctrl+S)")
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    )
                    .when_some(self.path.clone(), |row, p| {
                        row.child(
                            Button::new("nb-open-raw")
                                .ghost()
                                .xsmall()
                                .icon(IconName::FileText)
                                .label("JSON")
                                .tooltip("Open raw .ipynb JSON in text editor")
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.emit(NotebookEvent::OpenRawJson(p.clone()));
                                })),
                        )
                    }),
            )
            .when(self.connect_bar_open, |d| {
                d.child(
                    h_flex()
                        .px_3()
                        .py_1p5()
                        .gap_2()
                        .bg(c::surface())
                        .border_b_1()
                        .border_color(c::accent())
                        .text_xs()
                        .child(
                            div()
                                .font_semibold()
                                .text_color(c::accent())
                                .child("Jupyter Server URL:"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .px_2()
                                .py_0p5()
                                .rounded_sm()
                                .border_1()
                                .border_color(c::border_strong())
                                .bg(c::editor_dark())
                                .child(
                                    Textarea::new(&self.url_input)
                                        .appearance(false)
                                        .bordered(false),
                                ),
                        )
                        .child(
                            Button::new("nb-url-connect")
                                .primary()
                                .xsmall()
                                .label("Connect")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.connect_direct_from_input(cx);
                                })),
                        ),
                )
            })
            .when_some(self.banner.clone(), |d, (msg, is_err)| {
                d.child(
                    h_flex()
                        .px_3()
                        .py_1()
                        .gap_2()
                        .bg(c::surface())
                        .border_b_1()
                        .border_color(if is_err { c::red() } else { c::border() })
                        .text_xs()
                        .text_color(if is_err { c::red() } else { c::text_muted() })
                        .child(div().flex_1().child(msg))
                        .child(
                            div()
                                .id("nb-dismiss-banner")
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.banner = None;
                                    cx.notify();
                                }))
                                .child(Icon::new(IconName::Close).xsmall()),
                        ),
                )
            })
            .child(
                v_flex()
                    .id("nb-cells-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_4()
                    .gap_3()
                    .children(self.cells.iter().enumerate().map(|(ix, cell)| {
                        let is_active = self.active_cell == Some(ix);
                        let lines = cell.editor.read(cx).value().lines().count().max(1);
                        let editor_h =
                            ((lines.clamp(2, 26) as f32) * (self.font_size * 1.45) + 16.).max(52.);
                        let counter = if cell.running {
                            "[*]".to_owned()
                        } else if let Some(n) = cell.execution_count {
                            format!("[{n}]")
                        } else {
                            "[ ]".to_owned()
                        };
                        let md_source = if cell.kind == CellKind::Markdown {
                            Some(cell.editor.read(cx).value().to_string())
                        } else {
                            None
                        };
                        let outputs: Vec<AnyElement> = cell
                            .outputs
                            .iter()
                            .enumerate()
                            .map(|(oix, o)| self.render_output(ix, oix, o))
                            .collect();

                        v_flex()
                            .id(("nb-cell", ix))
                            .w_full()
                            .max_w(px(980.))
                            .rounded_md()
                            .border_1()
                            .border_color(if is_active { c::accent() } else { c::border() })
                            .bg(c::surface())
                            .overflow_hidden()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.active_cell = Some(ix);
                                    cx.notify();
                                }),
                            )
                            .child(
                                h_flex()
                                    .h(px(28.))
                                    .px_2()
                                    .gap_1p5()
                                    .border_b_1()
                                    .border_color(c::border())
                                    .text_xs()
                                    .when(cell.kind == CellKind::Code, |row| {
                                        row.child(
                                            Button::new(("nb-run-cell", ix))
                                                .ghost()
                                                .xsmall()
                                                .icon(IconName::ChevronRight)
                                                .label("Run")
                                                .disabled(cell.running)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.run_cell(ix, cx);
                                                })),
                                        )
                                        .child(
                                            div()
                                                .font_family(MONO)
                                                .text_color(if cell.running {
                                                    c::yellow()
                                                } else {
                                                    c::text_placeholder()
                                                })
                                                .child(counter),
                                        )
                                    })
                                    .when(cell.kind == CellKind::Markdown, |row| {
                                        row.child(
                                            Button::new(("nb-md-toggle", ix))
                                                .ghost()
                                                .xsmall()
                                                .label(if cell.editing_markdown {
                                                    "Preview"
                                                } else {
                                                    "Edit"
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if let Some(c) = this.cells.get_mut(ix) {
                                                        c.editing_markdown = !c.editing_markdown;
                                                        cx.notify();
                                                    }
                                                })),
                                        )
                                    })
                                    .child(
                                        div()
                                            .text_color(c::text_placeholder())
                                            .child(cell.kind.label()),
                                    )
                                    .child(div().flex_1())
                                    .when(ix > 0, |row| {
                                        row.child(
                                            Button::new(("nb-move-up", ix))
                                                .ghost()
                                                .xsmall()
                                                .icon(IconName::ArrowUp)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.move_cell(ix, -1, cx);
                                                })),
                                        )
                                    })
                                    .when(ix + 1 < cell_count, |row| {
                                        row.child(
                                            Button::new(("nb-move-down", ix))
                                                .ghost()
                                                .xsmall()
                                                .icon(IconName::ArrowDown)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.move_cell(ix, 1, cx);
                                                })),
                                        )
                                    })
                                    .child(
                                        Button::new(("nb-del-cell", ix))
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Delete)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.delete_cell(ix, cx);
                                            })),
                                    ),
                            )
                            .child(
                                if cell.kind == CellKind::Markdown && !cell.editing_markdown {
                                    div()
                                        .id(("nb-md-click", ix))
                                        .p_3()
                                        .bg(c::bg())
                                        .text_sm()
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.active_cell = Some(ix);
                                            if let Some(cell) = this.cells.get_mut(ix) {
                                                cell.editing_markdown = true;
                                                cell.editor.update(cx, |s, cx| s.focus(window, cx));
                                            }
                                            cx.notify();
                                        }))
                                        .child(
                                            TextView::markdown(
                                                ("nb-md-view", ix),
                                                md_source.unwrap_or_default(),
                                            )
                                            .style(md_style.clone())
                                            .selectable(true),
                                        )
                                        .into_any_element()
                                } else {
                                    div()
                                        .w_full()
                                        .h(px(editor_h))
                                        .bg(c::editor_dark())
                                        .child(
                                            Editor::new(&cell.editor)
                                                .bordered(false)
                                                .appearance(true)
                                                .font_family(MONO)
                                                .text_size(px(self.font_size))
                                                .h_full()
                                                .w_full()
                                                .bg(c::editor_dark()),
                                        )
                                        .into_any_element()
                                },
                            )
                            .when(!outputs.is_empty(), |card| {
                                card.child(
                                    v_flex()
                                        .p_2()
                                        .gap_1p5()
                                        .border_t_1()
                                        .border_color(c::border())
                                        .bg(c::surface())
                                        .children(outputs),
                                )
                            })
                    })),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{decode_base64, is_notebook_path, strip_ansi, CellKind, NotebookDoc};
    use crate::jupyter::NotebookOutput;

    #[test]
    fn detects_notebook_paths_case_insensitively() {
        assert!(is_notebook_path(Path::new("train.ipynb")));
        assert!(is_notebook_path(Path::new(r"C:\work\Model.IPYNB")));
        assert!(!is_notebook_path(Path::new("train.py")));
    }

    #[test]
    fn round_trips_ipynb_v4_cells_and_outputs() {
        let raw = r##"{
            "cells": [
                {
                    "id": "c1",
                    "cell_type": "markdown",
                    "metadata": {},
                    "source": ["# Title\n", "Hello"]
                },
                {
                    "id": "c2",
                    "cell_type": "code",
                    "execution_count": 2,
                    "metadata": {},
                    "source": ["x = 1\n", "print(x)"],
                    "outputs": [
                        { "output_type": "stream", "name": "stdout", "text": ["1\n"] },
                        {
                            "output_type": "execute_result",
                            "execution_count": 2,
                            "data": { "text/plain": ["1"] },
                            "metadata": {}
                        }
                    ]
                }
            ],
            "metadata": {
                "kernelspec": { "language": "python", "name": "python3" }
            },
            "nbformat": 4,
            "nbformat_minor": 5
        }"##;
        let doc = NotebookDoc::from_json_str(raw).unwrap();
        assert_eq!(doc.language_id(), "python");
        assert_eq!(doc.cells.len(), 2);
        assert_eq!(doc.cells[0].kind, CellKind::Markdown);
        assert_eq!(doc.cells[0].source, "# Title\nHello");
        assert_eq!(doc.cells[1].execution_count, Some(2));
        assert_eq!(doc.cells[1].outputs.len(), 2);

        let serialized = doc.to_json_pretty().unwrap();
        let reparsed = NotebookDoc::from_json_str(&serialized).unwrap();
        assert_eq!(reparsed.cells[1].source, "x = 1\nprint(x)");
        assert_eq!(
            reparsed.cells[1].outputs[0],
            NotebookOutput::Stream {
                name: "stdout".into(),
                text: "1\n".into(),
            }
        );
    }

    #[test]
    fn strips_ansi_and_decodes_base64() {
        assert_eq!(
            strip_ansi("\x1b[31mValueError\x1b[0m: bad input"),
            "ValueError: bad input"
        );
        assert_eq!(decode_base64("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(decode_base64("YWJj\nZA==").unwrap(), b"abcd");
    }

    #[test]
    fn converts_html_tables_and_preserves_extra_mimes() {
        let html = "<style>td{color:red}</style><table><tr><th>Name</th><th>Score</th></tr><tr><td>A100</td><td>99 &amp; up</td></tr></table>";
        assert_eq!(
            super::html_to_readable_text(html),
            "Name  |  Score\nA100  |  99 & up"
        );
        let raw = r##"{
            "cells": [{
                "id": "c1",
                "cell_type": "code",
                "execution_count": 1,
                "metadata": {},
                "source": ["x"],
                "outputs": [{
                    "output_type": "display_data",
                    "data": { "text/plain": ["ok"], "text/latex": ["$E=mc^2$"] },
                    "metadata": {}
                }]
            }],
            "metadata": {},
            "nbformat": 4,
            "nbformat_minor": 5
        }"##;
        let doc = NotebookDoc::from_json_str(raw).unwrap();
        let saved = doc.to_json_pretty().unwrap();
        assert!(saved.contains("text/latex"));
        assert!(saved.contains("$E=mc^2$"));
    }
}
