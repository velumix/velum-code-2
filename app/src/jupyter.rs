//! Jupyter Server HTTP & WebSocket client for native `.ipynb` notebook execution.
//!
//! Supports two kernel transports behind one unified output stream:
//! - **Direct Jupyter Server** (`http://` + RFC 6455 `ws://` for local servers, plus
//!   REST lifecycle calls via `reqwest`).
//! - **Extension-Provided Servers** (such as `google.colab` via the Node.js VS Code
//!   Extension Host sidecar, which uses the extension's authenticated `fetch` and
//!   `colabProxyWebSocket` transport).
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

static MSG_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KernelSource {
    Direct,
    Extension {
        collection_id: String,
        server_id: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JupyterServerInfo {
    pub label: String,
    pub base_url: String,
    pub token: String,
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    pub source: KernelSource,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KernelState {
    Disconnected,
    Connecting,
    Idle,
    Busy,
    Error,
}

impl KernelState {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Disconnected => "No Kernel",
            Self::Connecting => "Connecting…",
            Self::Idle => "Idle",
            Self::Busy => "Busy",
            Self::Error => "Error",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KernelSpecInfo {
    pub name: String,
    pub display_name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MimeBundle {
    #[serde(default)]
    pub text_plain: Option<String>,
    #[serde(default)]
    pub text_html: Option<String>,
    #[serde(default)]
    pub image_png: Option<String>,
    #[serde(default)]
    pub image_svg: Option<String>,
    /// Preserves all additional MIME entries (`text/latex`, `text/markdown`,
    /// `application/json`, `image/jpeg`, widget views, etc.) losslessly.
    #[serde(default)]
    pub extra: serde_json::Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NotebookOutput {
    Stream {
        name: String,
        text: String,
    },
    ExecuteResult {
        data: MimeBundle,
        execution_count: Option<u64>,
    },
    DisplayData {
        data: MimeBundle,
    },
    Error {
        ename: String,
        evalue: String,
        traceback: Vec<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IopubEvent {
    Status(String),
    ExecutionCount(u64),
    Output(NotebookOutput),
}

#[derive(Clone, Debug)]
pub enum CellExecutionEvent {
    ExecutionCount(u64),
    Output(NotebookOutput),
    Finished { ok: bool, error: Option<String> },
}

/// Generates a unique Jupyter wire-protocol message ID.
pub fn next_msg_id(prefix: &str) -> String {
    let seq = MSG_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{prefix}-{nanos:x}-{seq}")
}

/// Splits a pasted Jupyter URL such as `http://127.0.0.1:8888/tree?token=abc`
/// into `(normalized_base_url, extracted_token)`.
pub fn normalize_jupyter_url(raw: &str) -> (String, String) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return ("http://127.0.0.1:8888".into(), String::new());
    }
    let (before_query, query) = match trimmed.split_once('?') {
        Some((b, q)) => (b, Some(q)),
        None => (trimmed, None),
    };
    let mut token = String::new();
    if let Some(q) = query {
        for pair in q.split('&') {
            if let Some(val) = pair.strip_prefix("token=") {
                token = val.to_owned();
                break;
            }
        }
    }
    let with_scheme = if before_query.starts_with("http://") || before_query.starts_with("https://")
    {
        before_query.to_owned()
    } else {
        format!("http://{before_query}")
    };
    let mut base = with_scheme.trim_end_matches('/').to_owned();
    for suffix in ["/lab", "/tree", "/notebooks"] {
        if let Some(stripped) = base.strip_suffix(suffix) {
            base = stripped.to_owned();
            break;
        }
    }
    (base, token)
}

/// Builds a Jupyter Wire Protocol v5.3 `execute_request` JSON payload.
pub fn build_execute_request(msg_id: &str, session_id: &str, code: &str) -> Value {
    json!({
        "header": {
            "msg_id": msg_id,
            "username": "velum",
            "session": session_id,
            "msg_type": "execute_request",
            "version": "5.3",
        },
        "parent_header": {},
        "metadata": {},
        "content": {
            "code": code,
            "silent": false,
            "store_history": true,
            "user_expressions": {},
            "allow_stdin": false,
            "stop_on_error": true,
        },
        "buffers": [],
        "channel": "shell",
    })
}

/// Extracts string or string-array Jupyter JSON fields into one `String`.
pub fn join_json_text(val: &Value) -> String {
    match val {
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

/// Parses a Jupyter MIME `data` map into a typed [`MimeBundle`], preserving all unknown MIME keys.
pub fn parse_mime_bundle(data: &Value) -> MimeBundle {
    let Some(obj) = data.as_object() else {
        return MimeBundle::default();
    };
    let get_str = |key: &str| obj.get(key).map(join_json_text).filter(|s| !s.is_empty());
    let mut extra = serde_json::Map::new();
    for (k, v) in obj {
        if !matches!(
            k.as_str(),
            "text/plain" | "text/html" | "image/png" | "image/svg+xml"
        ) {
            extra.insert(k.clone(), v.clone());
        }
    }
    MimeBundle {
        text_plain: get_str("text/plain"),
        text_html: get_str("text/html"),
        image_png: get_str("image/png"),
        image_svg: get_str("image/svg+xml"),
        extra,
    }
}

/// Parses an incoming Jupyter `iopub` JSON message matching `parent_msg_id`.
pub fn parse_iopub_message(val: &Value, parent_msg_id: &str) -> Option<IopubEvent> {
    let parent = val
        .get("parent_header")
        .and_then(|h| h.get("msg_id"))
        .and_then(Value::as_str)?;
    if parent != parent_msg_id {
        return None;
    }
    let msg_type = val.get("msg_type").and_then(Value::as_str).or_else(|| {
        val.get("header")
            .and_then(|h| h.get("msg_type"))
            .and_then(Value::as_str)
    })?;
    let content = val.get("content")?;
    match msg_type {
        "status" => {
            let state = content.get("execution_state")?.as_str()?.to_owned();
            Some(IopubEvent::Status(state))
        }
        "execute_input" => {
            let count = content.get("execution_count")?.as_u64()?;
            Some(IopubEvent::ExecutionCount(count))
        }
        "stream" => {
            let name = content
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("stdout")
                .to_owned();
            let text = content.get("text").map(join_json_text).unwrap_or_default();
            Some(IopubEvent::Output(NotebookOutput::Stream { name, text }))
        }
        "execute_result" => {
            let data = content
                .get("data")
                .map(parse_mime_bundle)
                .unwrap_or_default();
            let execution_count = content.get("execution_count").and_then(Value::as_u64);
            Some(IopubEvent::Output(NotebookOutput::ExecuteResult {
                data,
                execution_count,
            }))
        }
        "display_data" | "update_display_data" => {
            let data = content
                .get("data")
                .map(parse_mime_bundle)
                .unwrap_or_default();
            Some(IopubEvent::Output(NotebookOutput::DisplayData { data }))
        }
        "error" => {
            let ename = content
                .get("ename")
                .and_then(Value::as_str)
                .unwrap_or("Error")
                .to_owned();
            let evalue = content
                .get("evalue")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let traceback = content
                .get("traceback")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            Some(IopubEvent::Output(NotebookOutput::Error {
                ename,
                evalue,
                traceback,
            }))
        }
        _ => None,
    }
}

fn http_client() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| format!("Failed to create HTTP client: {e}"))
}

fn apply_auth(
    mut req: reqwest::blocking::RequestBuilder,
    token: &str,
    headers: &[(String, String)],
) -> reqwest::blocking::RequestBuilder {
    if !token.is_empty() {
        req = req.header("Authorization", format!("token {token}"));
    }
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    req
}

/// Fetches available kernelspecs from a direct Jupyter Server (`GET /api/kernelspecs`).
pub fn fetch_kernelspecs_http(
    base_url: &str,
    token: &str,
    headers: &[(String, String)],
) -> Result<Vec<KernelSpecInfo>, String> {
    let client = http_client()?;
    let url = format!("{}/api/kernelspecs", base_url.trim_end_matches('/'));
    let resp = apply_auth(client.get(&url), token, headers)
        .send()
        .map_err(|e| format!("Could not reach Jupyter server at {base_url}: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Jupyter server returned HTTP {}", resp.status()));
    }
    let raw = resp
        .text()
        .map_err(|e| format!("Failed to read kernelspecs response: {e}"))?;
    let body: Value =
        serde_json::from_str(&raw).map_err(|e| format!("Invalid kernelspecs JSON: {e}"))?;
    let mut specs = Vec::new();
    if let Some(map) = body.get("kernelspecs").and_then(Value::as_object) {
        for (key, entry) in map {
            let spec = entry.get("spec").unwrap_or(entry);
            let display_name = spec
                .get("display_name")
                .and_then(Value::as_str)
                .unwrap_or(key)
                .to_owned();
            specs.push(KernelSpecInfo {
                name: key.clone(),
                display_name,
            });
        }
    }
    specs.sort_by(|a, b| a.display_name.cmp(&b.display_name));
    Ok(specs)
}

/// Starts a new kernel on a direct Jupyter Server (`POST /api/kernels`) and returns its ID.
pub fn start_kernel_http(
    base_url: &str,
    token: &str,
    headers: &[(String, String)],
    kernel_name: Option<&str>,
) -> Result<String, String> {
    let client = http_client()?;
    let url = format!("{}/api/kernels", base_url.trim_end_matches('/'));
    let body = match kernel_name {
        Some(name) if !name.is_empty() => json!({ "name": name }),
        _ => json!({}),
    };
    let req = client
        .post(&url)
        .header("Content-Type", "application/json")
        .body(body.to_string());
    let resp = apply_auth(req, token, headers)
        .send()
        .map_err(|e| format!("Failed to start Jupyter kernel: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Start kernel failed with HTTP {}", resp.status()));
    }
    let raw = resp
        .text()
        .map_err(|e| format!("Failed to read kernel start response: {e}"))?;
    let val: Value =
        serde_json::from_str(&raw).map_err(|e| format!("Invalid kernel start response: {e}"))?;
    val.get("id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| "Jupyter server did not return a kernel id".into())
}

pub fn interrupt_kernel_http(
    base_url: &str,
    token: &str,
    headers: &[(String, String)],
    kernel_id: &str,
) -> Result<(), String> {
    let client = http_client()?;
    let url = format!(
        "{}/api/kernels/{kernel_id}/interrupt",
        base_url.trim_end_matches('/')
    );
    let resp = apply_auth(client.post(&url), token, headers)
        .send()
        .map_err(|e| format!("Interrupt kernel failed: {e}"))?;
    if resp.status().is_success() {
        Ok(())
    } else {
        Err(format!("Interrupt returned HTTP {}", resp.status()))
    }
}

pub fn restart_kernel_http(
    base_url: &str,
    token: &str,
    headers: &[(String, String)],
    kernel_id: &str,
) -> Result<(), String> {
    let client = http_client()?;
    let url = format!(
        "{}/api/kernels/{kernel_id}/restart",
        base_url.trim_end_matches('/')
    );
    let resp = apply_auth(client.post(&url), token, headers)
        .send()
        .map_err(|e| format!("Restart kernel failed: {e}"))?;
    if resp.status().is_success() {
        Ok(())
    } else {
        Err(format!("Restart returned HTTP {}", resp.status()))
    }
}

/// Executes `code` against a local `http://` Jupyter kernel over RFC 6455 WebSocket
/// (`/api/kernels/{id}/channels`) and invokes `on_event` for each streamed output.
pub fn execute_direct_ws(
    base_url: &str,
    token: &str,
    headers: &[(String, String)],
    kernel_id: &str,
    code: &str,
    mut on_event: impl FnMut(CellExecutionEvent),
) {
    match execute_direct_ws_inner(base_url, token, headers, kernel_id, code, &mut on_event) {
        Ok(ok) => on_event(CellExecutionEvent::Finished { ok, error: None }),
        Err(err) => on_event(CellExecutionEvent::Finished {
            ok: false,
            error: Some(err),
        }),
    }
}

fn parse_http_host_port(base_url: &str) -> Result<(String, String), String> {
    let rest = if let Some(r) = base_url.strip_prefix("http://") {
        r
    } else if base_url.starts_with("https://") {
        return Err(
            "Direct HTTPS Jupyter WebSockets require the Node.js Extension Host sidecar.".into(),
        );
    } else {
        base_url
    };
    let (host_port, base_path) = match rest.split_once('/') {
        Some((hp, p)) => (hp, format!("/{}", p.trim_end_matches('/'))),
        None => (rest, String::new()),
    };
    let addr = if host_port.contains(':') {
        host_port.to_owned()
    } else {
        format!("{host_port}:80")
    };
    Ok((addr, base_path))
}

fn execute_direct_ws_inner(
    base_url: &str,
    token: &str,
    headers: &[(String, String)],
    kernel_id: &str,
    code: &str,
    on_event: &mut impl FnMut(CellExecutionEvent),
) -> Result<bool, String> {
    let (addr, base_path) = parse_http_host_port(base_url)?;
    let mut stream =
        TcpStream::connect(&addr).map_err(|e| format!("Failed to connect to {addr}: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(120)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));

    let session_id = next_msg_id("velum-sess");
    let ws_path = if token.is_empty() {
        format!("{base_path}/api/kernels/{kernel_id}/channels?session_id={session_id}")
    } else {
        format!(
            "{base_path}/api/kernels/{kernel_id}/channels?session_id={session_id}&token={token}"
        )
    };
    let mut req = format!(
        "GET {ws_path} HTTP/1.1\r\n\
         Host: {addr}\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
         Sec-WebSocket-Version: 13\r\n"
    );
    if !token.is_empty() {
        req.push_str(&format!("Authorization: token {token}\r\n"));
    }
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("WebSocket handshake write failed: {e}"))?;
    stream
        .flush()
        .map_err(|e| format!("WebSocket handshake flush failed: {e}"))?;

    let mut reader = BufReader::new(
        stream
            .try_clone()
            .map_err(|e| format!("WebSocket stream clone failed: {e}"))?,
    );
    let mut status_line = String::new();
    reader
        .read_line(&mut status_line)
        .map_err(|e| format!("WebSocket handshake read failed: {e}"))?;
    if !status_line.contains("101") {
        return Err(format!(
            "Jupyter WebSocket upgrade rejected: {}",
            status_line.trim()
        ));
    }
    loop {
        let mut hdr = String::new();
        let n = reader
            .read_line(&mut hdr)
            .map_err(|e| format!("WebSocket header read failed: {e}"))?;
        if n == 0 || hdr == "\r\n" || hdr == "\n" {
            break;
        }
    }

    let msg_id = next_msg_id("exec");
    let payload = build_execute_request(&msg_id, &session_id, code).to_string();
    let frame = encode_ws_client_frame(0x1, payload.as_bytes());
    stream
        .write_all(&frame)
        .map_err(|e| format!("Failed to send execute_request: {e}"))?;
    stream
        .flush()
        .map_err(|e| format!("Failed to flush execute_request: {e}"))?;

    let mut saw_error = false;
    let mut saw_busy = false;
    while let Some((opcode, data)) = read_ws_server_frame(&mut reader)? {
        match opcode {
            0x8 => break,
            0x9 => {
                let pong = encode_ws_client_frame(0xA, &data);
                let _ = stream.write_all(&pong);
                let _ = stream.flush();
            }
            0x1 => {
                let Ok(val) = serde_json::from_slice::<Value>(&data) else {
                    continue;
                };
                if let Some(ev) = parse_iopub_message(&val, &msg_id) {
                    match ev {
                        IopubEvent::Status(state) => {
                            if state == "busy" {
                                saw_busy = true;
                            } else if state == "idle" && saw_busy {
                                break;
                            }
                        }
                        IopubEvent::ExecutionCount(count) => {
                            on_event(CellExecutionEvent::ExecutionCount(count));
                        }
                        IopubEvent::Output(output) => {
                            if matches!(output, NotebookOutput::Error { .. }) {
                                saw_error = true;
                            }
                            on_event(CellExecutionEvent::Output(output));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Ok(!saw_error)
}

/// Encodes a masked RFC 6455 client frame (`FIN = 1`).
pub(crate) fn encode_ws_client_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mask = [0x37u8, 0xfa, 0x21, 0x3d];
    let len = payload.len();
    let mut out = Vec::with_capacity(len + 14);
    out.push(0x80 | (opcode & 0x0f));
    if len <= 125 {
        out.push(0x80 | (len as u8));
    } else if len <= u16::MAX as usize {
        out.push(0x80 | 126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(0x80 | 127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    out.extend_from_slice(&mask);
    for (i, b) in payload.iter().enumerate() {
        out.push(b ^ mask[i % 4]);
    }
    out
}

/// Decodes one RFC 6455 frame from a server stream.
pub(crate) fn read_ws_server_frame<R: Read>(
    reader: &mut R,
) -> Result<Option<(u8, Vec<u8>)>, String> {
    let mut header = [0u8; 2];
    match reader.read_exact(&mut header) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(format!("WebSocket read error: {e}")),
    }
    let opcode = header[0] & 0x0f;
    let masked = (header[1] & 0x80) != 0;
    let len_code = header[1] & 0x7f;
    let payload_len: usize = match len_code {
        0..=125 => len_code as usize,
        126 => {
            let mut ext = [0u8; 2];
            reader
                .read_exact(&mut ext)
                .map_err(|e| format!("WebSocket length read error: {e}"))?;
            u16::from_be_bytes(ext) as usize
        }
        _ => {
            let mut ext = [0u8; 8];
            reader
                .read_exact(&mut ext)
                .map_err(|e| format!("WebSocket length read error: {e}"))?;
            u64::from_be_bytes(ext) as usize
        }
    };
    let mask_key = if masked {
        let mut m = [0u8; 4];
        reader
            .read_exact(&mut m)
            .map_err(|e| format!("WebSocket mask read error: {e}"))?;
        Some(m)
    } else {
        None
    };
    let mut payload = vec![0u8; payload_len];
    reader
        .read_exact(&mut payload)
        .map_err(|e| format!("WebSocket payload read error: {e}"))?;
    if let Some(m) = mask_key {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= m[i % 4];
        }
    }
    Ok(Some((opcode, payload)))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use serde_json::json;

    use super::{
        build_execute_request, encode_ws_client_frame, normalize_jupyter_url, parse_iopub_message,
        read_ws_server_frame, IopubEvent, NotebookOutput,
    };

    #[test]
    fn normalizes_jupyter_urls_and_extracts_tokens() {
        assert_eq!(
            normalize_jupyter_url("http://127.0.0.1:8888/lab?token=secret123"),
            ("http://127.0.0.1:8888".into(), "secret123".into())
        );
        assert_eq!(
            normalize_jupyter_url("localhost:8888/tree/?token=abc&foo=1"),
            ("http://localhost:8888".into(), "abc".into())
        );
    }

    #[test]
    fn builds_and_parses_jupyter_wire_messages() {
        let req = build_execute_request("m1", "s1", "print(42)");
        assert_eq!(req["header"]["msg_type"], "execute_request");
        assert_eq!(req["content"]["code"], "print(42)");

        let stream = json!({
            "parent_header": { "msg_id": "m1" },
            "msg_type": "stream",
            "content": { "name": "stdout", "text": "42\n" }
        });
        assert_eq!(
            parse_iopub_message(&stream, "m1"),
            Some(IopubEvent::Output(NotebookOutput::Stream {
                name: "stdout".into(),
                text: "42\n".into(),
            }))
        );
        assert_eq!(parse_iopub_message(&stream, "other"), None);

        let result = json!({
            "parent_header": { "msg_id": "m1" },
            "msg_type": "execute_result",
            "content": {
                "execution_count": 3,
                "data": { "text/plain": "42", "image/png": "iVBORw0KGgo=" }
            }
        });
        match parse_iopub_message(&result, "m1") {
            Some(IopubEvent::Output(NotebookOutput::ExecuteResult {
                data,
                execution_count,
            })) => {
                assert_eq!(execution_count, Some(3));
                assert_eq!(data.text_plain.as_deref(), Some("42"));
                assert_eq!(data.image_png.as_deref(), Some("iVBORw0KGgo="));
            }
            other => panic!("unexpected iopub event: {other:?}"),
        }
    }

    #[test]
    fn websocket_frame_encode_decode_round_trip() {
        let msg = "hello jupyter websocket payload".repeat(20);
        let wire = encode_ws_client_frame(0x1, msg.as_bytes());
        let mut cur = Cursor::new(wire);
        let (op, decoded) = read_ws_server_frame(&mut cur).unwrap().unwrap();
        assert_eq!(op, 0x1);
        assert_eq!(String::from_utf8(decoded).unwrap(), msg);
    }
}
