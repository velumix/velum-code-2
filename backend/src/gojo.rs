//! Built-in standalone Gojo Roblox Studio MCP proxy & two-way Luau sync engine.
//!
//! Runs directly inside VelumCode 2.0 with zero external `gojo.exe` dependency:
//! - Connects lazily to Roblox Studio's built-in MCP server (`%LOCALAPPDATA%\Roblox\mcp.bat`)
//!   over stdio JSON-RPC 2.0 with `CREATE_NO_WINDOW` (no flashing consoles).
//! - Exposes native Studio discovery, `execute_luau`, bulk `pull_scripts`,
//!   batched/chunked `push_scripts` (`dry_run` / `create_missing`), live
//!   `inspect_place_tree`, live `search_scripts`, local `.gojo/snapshots`
//!   backup/restore, and `doctor` health checks.

use crate::app_handle::AppHandle;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const TOOL_TIMEOUT: Duration = Duration::from_secs(45);
const STUDIO_PROCESS_NAME: &str = "RobloxStudioBeta.exe";
const SNAPSHOTS_REL_DIR: &str = ".gojo/snapshots";
const MAX_PUSH_CHUNK_BYTES: usize = 36_000;

pub const DEFAULT_SERVICES: &[&str] = &[
    "Workspace",
    "Lighting",
    "ReplicatedFirst",
    "ReplicatedStorage",
    "ServerScriptService",
    "ServerStorage",
    "StarterGui",
    "StarterPack",
    "StarterPlayer",
    "SoundService",
    "Teams",
    "Chat",
    "TextChatService",
    "TestService",
];

fn null_or_missing_as_empty<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StudioInfo {
    pub id: String,
    // Roblox MCP reports `null` (or omits) the name while a place is loading.
    #[serde(default, deserialize_with = "null_or_missing_as_empty")]
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DoctorCheck {
    pub name: String,
    pub status: String,
    pub detail: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DoctorReport {
    pub studio_running: bool,
    pub mcp_bat_found: bool,
    pub mcp_bat_path: Option<String>,
    pub studios: Vec<StudioInfo>,
    pub place_json_found: bool,
    pub local_script_count: usize,
    pub checks: Vec<DoctorCheck>,
}

fn hidden_command(program: &str) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

pub fn mcp_bat_path() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(base).join("Roblox").join("mcp.bat"))
}

pub fn is_studio_running() -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
            TH32CS_SNAPPROCESS,
        };
        let target = STUDIO_PROCESS_NAME.to_ascii_lowercase();
        unsafe {
            let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
                return false;
            };
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut found = false;
            if Process32FirstW(snap, &mut entry).is_ok() {
                loop {
                    let len = entry
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let exe = String::from_utf16_lossy(&entry.szExeFile[..len]);
                    if exe.to_ascii_lowercase() == target {
                        found = true;
                        break;
                    }
                    if Process32NextW(snap, &mut entry).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
            found
        }
    }
    #[cfg(not(windows))]
    {
        false
    }
}

struct StudioMcpClient {
    child: Mutex<Option<Child>>,
    stdin: Mutex<Option<ChildStdin>>,
    rx: Mutex<mpsc::Receiver<Result<String, String>>>,
    exited: Arc<AtomicBool>,
    call_lock: Mutex<()>,
    next_id: AtomicI64,
}

impl StudioMcpClient {
    fn start_and_init() -> Result<Self, String> {
        let bat = mcp_bat_path().ok_or_else(|| "LOCALAPPDATA is not set.".to_string())?;
        if !bat.is_file() {
            return Err(format!(
                "Roblox Studio MCP launcher not found at {} (install Roblox Studio and enable Studio MCP).",
                bat.display()
            ));
        }

        let mut cmd = hidden_command("cmd.exe");
        cmd.args(["/c", "cd /d %LOCALAPPDATA%\\Roblox && .\\mcp.bat"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to launch Roblox Studio mcp.bat: {e}"))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "Failed to open Roblox MCP stdin pipe.".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Failed to open Roblox MCP stdout pipe.".to_string())?;

        let (tx, rx) = mpsc::channel();
        let exited = Arc::new(AtomicBool::new(false));
        let exited_bg = exited.clone();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) => {
                        exited_bg.store(true, Ordering::Release);
                        let _ = tx.send(Err("Roblox Studio MCP closed stdout.".into()));
                        break;
                    }
                    Ok(_) => {
                        let trimmed = line.trim().to_string();
                        if !trimmed.is_empty() && tx.send(Ok(trimmed)).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        exited_bg.store(true, Ordering::Release);
                        let _ = tx.send(Err(format!("Roblox Studio MCP read error: {e}")));
                        break;
                    }
                }
            }
        });

        let client = Self {
            child: Mutex::new(Some(child)),
            stdin: Mutex::new(Some(stdin)),
            rx: Mutex::new(rx),
            exited,
            call_lock: Mutex::new(()),
            next_id: AtomicI64::new(1),
        };
        client.initialize()?;
        Ok(client)
    }

    fn is_alive(&self) -> bool {
        !self.exited.load(Ordering::Acquire)
    }

    fn write_json(&self, msg: &Value) -> Result<(), String> {
        let mut line = serde_json::to_string(msg).map_err(|e| e.to_string())?;
        line.push('\n');
        let mut guard = self.stdin.lock().unwrap_or_else(|p| p.into_inner());
        let stdin = guard
            .as_mut()
            .ok_or_else(|| "Roblox Studio MCP stdin closed.".to_string())?;
        stdin
            .write_all(line.as_bytes())
            .and_then(|_| stdin.flush())
            .map_err(|e| format!("Write to Roblox MCP failed: {e}"))
    }

    fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        let _lock = self.call_lock.lock().unwrap_or_else(|p| p.into_inner());
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.write_json(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))?;
        let deadline = Instant::now() + timeout;
        let rx = self.rx.lock().unwrap_or_else(|p| p.into_inner());
        loop {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return Err(format!(
                    "Timed out waiting for Roblox Studio MCP response to `{method}`."
                ));
            }
            let raw = rx
                .recv_timeout(rem)
                .map_err(|_| format!("Timed out waiting for Roblox Studio MCP (`{method}`)."))??;
            let Ok(val) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            if val.get("id").and_then(Value::as_i64) != Some(id) {
                continue;
            }
            if let Some(err) = val.get("error") {
                let msg = err["message"].as_str().unwrap_or("Roblox MCP error");
                return Err(format!("Roblox Studio MCP `{method}` error: {msg}"));
            }
            return Ok(val.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    fn initialize(&self) -> Result<(), String> {
        let _ = self.request(
            "initialize",
            json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {
                    "name": "velum-code-gojo",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }),
            STARTUP_TIMEOUT,
        )?;
        let _ = self.write_json(&json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized",
            "params": {}
        }));
        Ok(())
    }

    fn call_tool_text(&self, name: &str, arguments: Map<String, Value>) -> Result<String, String> {
        let result = self.request(
            "tools/call",
            json!({
                "name": name,
                "arguments": Value::Object(arguments),
            }),
            TOOL_TIMEOUT,
        )?;
        let is_error = result["isError"].as_bool().unwrap_or(false);
        let mut texts = Vec::new();
        if let Some(blocks) = result["content"].as_array() {
            for b in blocks {
                if let Some(t) = b["text"].as_str() {
                    if !t.is_empty() {
                        texts.push(t.to_string());
                    }
                }
            }
        }
        let joined = texts.join("\n");
        if is_error {
            return Err(if joined.is_empty() {
                format!("Roblox Studio tool `{name}` returned an error.")
            } else {
                joined
            });
        }
        Ok(joined)
    }

    fn close(&self) {
        self.exited.store(true, Ordering::Release);
        if let Ok(mut s) = self.stdin.lock() {
            s.take();
        }
        if let Ok(mut c) = self.child.lock() {
            if let Some(mut child) = c.take() {
                let pid = child.id();
                #[cfg(windows)]
                {
                    let _ = hidden_command("taskkill")
                        .args(["/PID", &pid.to_string(), "/T", "/F"])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                }
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

impl Drop for StudioMcpClient {
    fn drop(&mut self) {
        self.close();
    }
}

pub struct GojoState {
    client: Mutex<Option<Arc<StudioMcpClient>>>,
}

impl Default for GojoState {
    fn default() -> Self {
        Self {
            client: Mutex::new(None),
        }
    }
}

impl GojoState {
    fn ensure_client(&self) -> Result<Arc<StudioMcpClient>, String> {
        let mut guard = self.client.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(existing) = guard.as_ref() {
            if existing.is_alive() {
                return Ok(existing.clone());
            }
        }
        let fresh = Arc::new(StudioMcpClient::start_and_init()?);
        *guard = Some(fresh.clone());
        Ok(fresh)
    }

    fn reset_client(&self) {
        let mut guard = self.client.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(c) = guard.take() {
            c.close();
        }
    }

    pub fn shutdown(&self) {
        self.reset_client();
    }

    fn call_studio(&self, name: &str, args: Map<String, Value>) -> Result<String, String> {
        let mut last_err = String::new();
        for attempt in 0..2 {
            let client = self.ensure_client()?;
            match client.call_tool_text(name, args.clone()) {
                Ok(text) => return Ok(text),
                Err(err) => {
                    last_err = err;
                    if !client.is_alive() || attempt == 0 {
                        self.reset_client();
                    }
                }
            }
        }
        Err(last_err)
    }

    pub fn list_studios(&self) -> Result<Vec<StudioInfo>, String> {
        let text = self.call_studio("list_roblox_studios", Map::new())?;
        #[derive(Deserialize)]
        struct Listing {
            #[serde(default)]
            studios: Vec<StudioInfo>,
        }
        let mut parsed: Listing = serde_json::from_str(&text)
            .map_err(|e| format!("Failed to parse Roblox Studios list: {e} (raw: {text})"))?;
        for studio in &mut parsed.studios {
            if studio.name.trim().is_empty() {
                studio.name = studio.id.clone();
            }
        }
        Ok(parsed.studios)
    }

    fn resolve_studio(&self, requested: &str) -> Result<StudioInfo, String> {
        let req = requested.trim();
        let studios = self.list_studios()?;
        if studios.is_empty() {
            return Err(
                "No connected Roblox Studio instances found. Open a place in Roblox Studio with MCP enabled."
                    .into(),
            );
        }
        if !req.is_empty() {
            if let Some(exact) = studios.iter().find(|s| s.id.eq_ignore_ascii_case(req)) {
                return Ok(exact.clone());
            }
            if let Some(by_name) = studios
                .iter()
                .find(|s| s.name.to_ascii_lowercase().contains(&req.to_ascii_lowercase()))
            {
                return Ok(by_name.clone());
            }
            return Err(format!("No open Roblox Studio matches '{req}'."));
        }
        Ok(studios[0].clone())
    }

    pub fn execute_luau(&self, code: &str, studio_id: &str) -> Result<Value, String> {
        if code.trim().is_empty() {
            return Err("Luau code cannot be empty.".into());
        }
        let studio = self.resolve_studio(studio_id)?;
        let mut args = Map::new();
        args.insert("code".into(), json!(code));
        args.insert("studio_id".into(), json!(studio.id));
        let output = self.call_studio("execute_luau", args)?;
        Ok(json!({
            "studio": studio,
            "output": output,
        }))
    }

    pub fn doctor(&self, workspace: &Path) -> DoctorReport {
        let studio_running = is_studio_running();
        let bat = mcp_bat_path();
        let mcp_bat_found = bat.as_ref().is_some_and(|p| p.is_file());
        let place_json_found = workspace.join("place.json").is_file();
        let local_script_count = count_local_luau_scripts(workspace);

        let mut checks = vec![
            DoctorCheck {
                name: "Roblox Studio Process".into(),
                status: if studio_running { "pass" } else { "warn" }.into(),
                detail: if studio_running {
                    "RobloxStudioBeta.exe is running.".into()
                } else {
                    "Roblox Studio is not currently open.".into()
                },
            },
            DoctorCheck {
                name: "Roblox Built-in MCP Launcher".into(),
                status: if mcp_bat_found { "pass" } else { "fail" }.into(),
                detail: match &bat {
                    Some(p) if p.is_file() => format!("Found {}", p.display()),
                    Some(p) => format!("Missing {}", p.display()),
                    None => "LOCALAPPDATA is unavailable.".into(),
                },
            },
            DoctorCheck {
                name: "Workspace Gojo Project".into(),
                status: if place_json_found { "pass" } else { "info" }.into(),
                detail: if place_json_found {
                    format!("place.json detected ({local_script_count} local .luau scripts).")
                } else {
                    format!(
                        "No place.json yet ({local_script_count} .luau files). Run Pull from Studio to initialize."
                    )
                },
            },
        ];

        let studios = if studio_running && mcp_bat_found {
            match self.list_studios() {
                Ok(list) => {
                    checks.push(DoctorCheck {
                        name: "Studio MCP Handshake".into(),
                        status: if list.is_empty() { "warn" } else { "pass" }.into(),
                        detail: if list.is_empty() {
                            "Connected to mcp.bat, waiting for an open place.".into()
                        } else {
                            format!(
                                "Connected to {} Studio instance(s): {}",
                                list.len(),
                                list.iter()
                                    .map(|s| s.name.as_str())
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            )
                        },
                    });
                    list
                }
                Err(err) => {
                    checks.push(DoctorCheck {
                        name: "Studio MCP Handshake".into(),
                        status: "fail".into(),
                        detail: err,
                    });
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        };

        DoctorReport {
            studio_running,
            mcp_bat_found,
            mcp_bat_path: bat.map(|p| p.display().to_string()),
            studios,
            place_json_found,
            local_script_count,
            checks,
        }
    }

    pub fn inspect_place_tree(
        &self,
        studio_id: &str,
        services: Vec<String>,
        max_depth: usize,
        max_nodes: usize,
        scripts_only: bool,
    ) -> Result<Value, String> {
        let studio = self.resolve_studio(studio_id)?;
        let depth = max_depth.clamp(1, 25);
        let limit = max_nodes.clamp(10, 5000);
        let svcs = if services.is_empty() {
            DEFAULT_SERVICES.iter().map(|s| (*s).to_string()).collect()
        } else {
            services
        };
        let services_lit = lua_string_literal(&serde_json::to_string(&svcs).unwrap_or_else(|_| "[]".into()));
        let code = format!(
            r#"local HttpService = game:GetService("HttpService")
local requested = HttpService:JSONDecode({services_lit})
local scriptsOnly = {scripts_only}
local maxDepth = {depth}
local maxNodes = {limit}
local totalNodes = 0
local truncated = false
local classCounts = {{}}
local function countLines(src)
	if not src or #src == 0 then return 0 end
	local _, n = string.gsub(src, "\n", "\n")
	return n + 1
end
local function walk(inst, d)
	if totalNodes >= maxNodes then truncated = true; return nil end
	local isScript = inst:IsA("LuaSourceContainer")
	local children = {{}}
	if d < maxDepth then
		for _, ch in ipairs(inst:GetChildren()) do
			local sub = walk(ch, d + 1)
			if sub then table.insert(children, sub) end
		end
	end
	if scriptsOnly and not isScript and #children == 0 then return nil end
	totalNodes = totalNodes + 1
	classCounts[inst.ClassName] = (classCounts[inst.ClassName] or 0) + 1
	local node = {{
		name = inst.Name,
		className = inst.ClassName,
		childCount = #inst:GetChildren(),
		children = children,
	}}
	if isScript then
		local ok, src = pcall(function() return inst.Source end)
		if ok then node.lines = countLines(src) end
	end
	return node
end
local roots = {{}}
for _, svcName in ipairs(requested) do
	local ok, svc = pcall(function() return game:GetService(svcName) end)
	if ok and svc then
		local n = walk(svc, 0)
		if n then table.insert(roots, n) end
	end
end
return HttpService:JSONEncode({{
	studioName = game.Name,
	nodes = roots,
	totalNodes = totalNodes,
	truncated = truncated,
	classCounts = classCounts,
}})"#
        );
        let mut args = Map::new();
        args.insert("code".into(), json!(code));
        args.insert("studio_id".into(), json!(studio.id));
        let raw = self.call_studio("execute_luau", args)?;
        let parsed: Value = serde_json::from_str(extract_json_payload(&raw))
            .unwrap_or_else(|_| json!({ "studioName": studio.name, "raw": raw }));
        Ok(parsed)
    }

    pub fn search_scripts(
        &self,
        query: &str,
        studio_id: &str,
        services: Vec<String>,
        max_matches: usize,
    ) -> Result<Value, String> {
        let q = query.trim();
        if q.is_empty() {
            return Err("Provide a non-empty search query.".into());
        }
        let studio = self.resolve_studio(studio_id)?;
        let limit = max_matches.clamp(1, 200);
        let svcs = if services.is_empty() {
            DEFAULT_SERVICES.iter().map(|s| (*s).to_string()).collect()
        } else {
            services
        };
        let services_lit = lua_string_literal(&serde_json::to_string(&svcs).unwrap_or_else(|_| "[]".into()));
        let query_lit = lua_string_literal(&q.to_ascii_lowercase());
        let code = format!(
            r#"local HttpService = game:GetService("HttpService")
local requested = HttpService:JSONDecode({services_lit})
local needle = {query_lit}
local maxMatches = {limit}
local matches = {{}}
local scanned = 0
local function scan(inst, path)
	if #matches >= maxMatches then return end
	if inst:IsA("LuaSourceContainer") then
		scanned = scanned + 1
		local ok, src = pcall(function() return inst.Source end)
		if ok and type(src) == "string" then
			local lineNo = 0
			for line in (src .. "\n"):gmatch("(.-)\n") do
				lineNo = lineNo + 1
				if string.find(string.lower(line), needle, 1, true) then
					table.insert(matches, {{
						path = path,
						className = inst.ClassName,
						line = lineNo,
						text = string.sub(line, 1, 200),
					}})
					if #matches >= maxMatches then return end
				end
			end
		end
	end
	for _, ch in ipairs(inst:GetChildren()) do
		scan(ch, path .. "/" .. ch.Name)
		if #matches >= maxMatches then return end
	end
end
for _, svcName in ipairs(requested) do
	local ok, svc = pcall(function() return game:GetService(svcName) end)
	if ok and svc then scan(svc, svcName) end
end
return HttpService:JSONEncode({{
	studioName = game.Name,
	scannedScripts = scanned,
	matches = matches,
}})"#
        );
        let mut args = Map::new();
        args.insert("code".into(), json!(code));
        args.insert("studio_id".into(), json!(studio.id));
        let raw = self.call_studio("execute_luau", args)?;
        let parsed: Value = serde_json::from_str(extract_json_payload(&raw))
            .unwrap_or_else(|_| json!({ "studioName": studio.name, "raw": raw }));
        Ok(parsed)
    }

    pub fn pull_scripts(
        &self,
        workspace: &Path,
        studio_id: &str,
        services: Vec<String>,
        max_depth: usize,
    ) -> Result<Value, String> {
        let studio = self.resolve_studio(studio_id)?;
        let depth = if max_depth == 0 { 25 } else { max_depth.min(25) };
        let svcs = if services.is_empty() {
            DEFAULT_SERVICES.iter().map(|s| (*s).to_string()).collect()
        } else {
            services
        };
        let services_lit = lua_string_literal(&serde_json::to_string(&svcs).unwrap_or_else(|_| "[]".into()));
        let code = format!(
            r#"local HttpService = game:GetService("HttpService")
local requested = HttpService:JSONDecode({services_lit})
local maxDepth = {depth}
local files = {{}}
local function walk(inst, segments, d)
	if d > maxDepth then return end
	local isScript = inst:IsA("Script") or inst:IsA("LocalScript") or inst:IsA("ModuleScript")
	local hasScriptChild = false
	for _, ch in ipairs(inst:GetChildren()) do
		if ch:IsA("LuaSourceContainer") or ch:FindFirstChildWhichIsA("LuaSourceContainer", true) then
			hasScriptChild = true
			break
		end
	end
	if isScript then
		local ok, src = pcall(function() return inst.Source end)
		if ok then
			table.insert(files, {{
				segments = segments,
				className = inst.ClassName,
				hasChildren = hasScriptChild,
				source = src or "",
			}})
		end
	end
	for _, ch in ipairs(inst:GetChildren()) do
		local nextSegs = {{}}
		for i, s in ipairs(segments) do nextSegs[i] = s end
		table.insert(nextSegs, ch.Name)
		walk(ch, nextSegs, d + 1)
	end
end
for _, svcName in ipairs(requested) do
	local ok, svc = pcall(function() return game:GetService(svcName) end)
	if ok and svc then
		for _, ch in ipairs(svc:GetChildren()) do
			walk(ch, {{svcName, ch.Name}}, 1)
		end
	end
end
return HttpService:JSONEncode({{
	studioName = game.Name,
	files = files,
}})"#
        );

        let mut args = Map::new();
        args.insert("code".into(), json!(code));
        args.insert("studio_id".into(), json!(studio.id));
        let raw = self.call_studio("execute_luau", args)?;

        #[derive(Deserialize)]
        struct PulledScript {
            segments: Vec<String>,
            #[serde(rename = "className")]
            class_name: String,
            #[serde(rename = "hasChildren", default)]
            has_children: bool,
            #[serde(default)]
            source: String,
        }
        #[derive(Deserialize)]
        struct PullPayload {
            #[serde(rename = "studioName", default)]
            studio_name: String,
            #[serde(default)]
            files: Vec<PulledScript>,
        }
        let payload: PullPayload = serde_json::from_str(extract_json_payload(&raw))
            .map_err(|e| format!("Failed to parse Studio pull export: {e}"))?;

        let mut written = 0usize;
        let mut collisions = 0usize;
        let mut seen_paths = HashSet::new();
        let mut services_touched = BTreeMap::<String, String>::new();

        for file in &payload.files {
            if file.segments.is_empty() {
                continue;
            }
            let service = &file.segments[0];
            services_touched.insert(service.clone(), format!("src/{service}"));
            let ext = match file.class_name.as_str() {
                "Script" => ".server.luau",
                "LocalScript" => ".client.luau",
                _ => ".luau",
            };
            let mut rel = PathBuf::from("src");
            for seg in &file.segments[..file.segments.len() - 1] {
                rel.push(sanitize_segment(seg));
            }
            let leaf = sanitize_segment(file.segments.last().unwrap());
            if file.has_children {
                rel.push(&leaf);
                rel.push(format!("init{ext}"));
            } else {
                rel.push(format!("{leaf}{ext}"));
            }
            let key = rel.to_string_lossy().to_ascii_lowercase();
            if !seen_paths.insert(key) {
                collisions += 1;
                continue;
            }
            let full = workspace.join(&rel);
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            fs::write(&full, &file.source).map_err(|e| e.to_string())?;
            written += 1;
        }

        // Write/refresh place.json service mapping
        let mut tree = Map::new();
        tree.insert("$className".into(), json!("DataModel"));
        for (svc, rel) in &services_touched {
            tree.insert(svc.clone(), json!({ "$path": rel }));
        }
        let place = json!({
            "name": if payload.studio_name.is_empty() { studio.name.clone() } else { payload.studio_name.clone() },
            "tree": Value::Object(tree),
        });
        fs::write(
            workspace.join("place.json"),
            serde_json::to_string_pretty(&place).unwrap_or_default(),
        )
        .map_err(|e| e.to_string())?;

        Ok(json!({
            "ok": true,
            "studio": studio,
            "written": written,
            "collisions": collisions,
            "services": services_touched.keys().collect::<Vec<_>>(),
            "message": format!("Pulled {written} script(s) from '{}' into place.json + src/.", studio.name),
        }))
    }

    pub fn push_scripts(
        &self,
        workspace: &Path,
        studio_id: &str,
        services: Vec<String>,
        dry_run: bool,
        create_missing: bool,
    ) -> Result<Value, String> {
        let local_files = collect_local_scripts(workspace, &services)?;
        if local_files.is_empty() {
            return Err("No local .luau scripts found under src/ (or place.json).".into());
        }
        let studio = self.resolve_studio(studio_id)?;

        let mut updated = 0usize;
        let mut created = 0usize;
        let mut missing = Vec::new();
        let mut mismatched = Vec::new();
        let mut skipped_unchanged = 0usize;

        for item in &local_files {
            let segs_lit = lua_string_literal(&serde_json::to_string(&item.segments).unwrap_or_else(|_| "[]".into()));
            let cls_lit = lua_string_literal(&item.class_name);
            let chunks: Vec<&str> = split_utf8_chunks(&item.source, MAX_PUSH_CHUNK_BYTES);
            let total_chunks = chunks.len().max(1);

            for (ci, chunk) in chunks.into_iter().enumerate() {
                let chunk_lit = lua_string_literal(chunk);
                let is_first = ci == 0;
                let is_last = ci + 1 == total_chunks;
                let code = format!(
                    r#"local HttpService = game:GetService("HttpService")
local segs = HttpService:JSONDecode({segs_lit})
local expectedClass = {cls_lit}
local dryRun = {dry_run}
local createMissing = {create_missing}
local isFirst = {is_first}
local isLast = {is_last}
local chunk = {chunk_lit}
local cur = game:GetService(segs[1])
if not cur then return HttpService:JSONEncode({{ status = "missing_service" }}) end
for i = 2, #segs - 1 do
	local nextInst = cur:FindFirstChild(segs[i])
	if not nextInst then
		if createMissing and not dryRun then
			local f = Instance.new("Folder")
			f.Name = segs[i]
			f.Parent = cur
			nextInst = f
		else
			return HttpService:JSONEncode({{ status = "missing" }})
		end
	end
	cur = nextInst
end
local leafName = segs[#segs]
local target = nil
for _, ch in ipairs(cur:GetChildren()) do
	if ch.Name == leafName and ch.ClassName == expectedClass then
		target = ch
		break
	end
end
if not target then
	local sameName = cur:FindFirstChild(leafName)
	if sameName and sameName:IsA("LuaSourceContainer") and sameName.ClassName ~= expectedClass then
		return HttpService:JSONEncode({{ status = "class_mismatch", actual = sameName.ClassName }})
	end
	if not createMissing then
		return HttpService:JSONEncode({{ status = "missing" }})
	end
	if dryRun then
		return HttpService:JSONEncode({{ status = "would_create" }})
	end
	target = Instance.new(expectedClass)
	target.Name = leafName
	target.Parent = cur
	if isFirst then target.Source = chunk else target.Source = target.Source .. chunk end
	return HttpService:JSONEncode({{ status = if isLast then "created" else "chunk" }})
end
if dryRun then
	return HttpService:JSONEncode({{ status = "would_update" }})
end
if isFirst and isLast and target.Source == chunk then
	return HttpService:JSONEncode({{ status = "unchanged" }})
end
if isFirst then target.Source = chunk else target.Source = target.Source .. chunk end
return HttpService:JSONEncode({{ status = if isLast then "updated" else "chunk" }})"#
                );
                let mut args = Map::new();
                args.insert("code".into(), json!(code));
                args.insert("studio_id".into(), json!(studio.id));
                let raw = self.call_studio("execute_luau", args)?;
                let res: Value = serde_json::from_str(extract_json_payload(&raw)).unwrap_or(Value::Null);
                let st = res["status"].as_str().unwrap_or("updated");
                match st {
                    "updated" | "would_update" => updated += 1,
                    "created" | "would_create" => created += 1,
                    "unchanged" => skipped_unchanged += 1,
                    "missing" | "missing_service" => {
                        missing.push(item.segments.join("/"));
                        break;
                    }
                    "class_mismatch" => {
                        mismatched.push(format!(
                            "{} (expected {}, found {})",
                            item.segments.join("/"),
                            item.class_name,
                            res["actual"].as_str().unwrap_or("?")
                        ));
                        break;
                    }
                    _ => {}
                }
            }
        }

        let verb = if dry_run { "Dry-run preview" } else { "Pushed" };
        Ok(json!({
            "ok": true,
            "studio": studio,
            "dry_run": dry_run,
            "updated": updated,
            "created": created,
            "unchanged": skipped_unchanged,
            "missing": missing,
            "mismatched": mismatched,
            "message": format!(
                "{verb} against '{}': {updated} updated, {created} created, {skipped_unchanged} unchanged, {} missing.",
                studio.name,
                missing.len()
            ),
        }))
    }

    pub fn snapshot_scripts(&self, workspace: &Path, label: &str) -> Result<Value, String> {
        let src_dir = workspace.join("src");
        if !src_dir.is_dir() {
            return Err("No local src/ directory found to snapshot. Pull from Studio first.".into());
        }
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let slug: String = label
            .chars()
            .map(|ch| if ch.is_ascii_alphanumeric() { ch.to_ascii_lowercase() } else { '-' })
            .collect();
        let slug = slug.trim_matches('-');
        let snap_id = if slug.is_empty() {
            format!("snap-{ts}")
        } else {
            format!("snap-{ts}-{}", &slug[..slug.len().min(32)])
        };
        let dest = workspace.join(SNAPSHOTS_REL_DIR).join(&snap_id);
        let count = copy_dir_recursive(&src_dir, &dest.join("src"))?;
        if workspace.join("place.json").is_file() {
            let _ = fs::copy(workspace.join("place.json"), dest.join("place.json"));
        }
        Ok(json!({
            "ok": true,
            "snapshot_id": snap_id,
            "files": count,
            "path": dest.display().to_string(),
            "message": format!("Saved Gojo snapshot '{snap_id}' ({count} files)."),
        }))
    }

    pub fn restore_scripts(&self, workspace: &Path, snapshot_id: &str) -> Result<Value, String> {
        let id = snapshot_id.trim();
        if id.is_empty() || id.contains("..") || id.contains('/') || id.contains('\\') {
            return Err("Invalid snapshot_id.".into());
        }
        let snap_dir = workspace.join(SNAPSHOTS_REL_DIR).join(id);
        let snap_src = snap_dir.join("src");
        if !snap_src.is_dir() {
            return Err(format!("Snapshot '{id}' not found under {SNAPSHOTS_REL_DIR}."));
        }
        let count = copy_dir_recursive(&snap_src, &workspace.join("src"))?;
        if snap_dir.join("place.json").is_file() {
            let _ = fs::copy(snap_dir.join("place.json"), workspace.join("place.json"));
        }
        Ok(json!({
            "ok": true,
            "snapshot_id": id,
            "files": count,
            "message": format!("Restored {count} files from Gojo snapshot '{id}'."),
        }))
    }
}

struct LocalScript {
    segments: Vec<String>,
    class_name: String,
    source: String,
}

fn collect_local_scripts(workspace: &Path, filter_services: &[String]) -> Result<Vec<LocalScript>, String> {
    let mut service_roots: Vec<(String, PathBuf)> = Vec::new();
    let place_path = workspace.join("place.json");
    if place_path.is_file() {
        if let Ok(raw) = fs::read_to_string(&place_path) {
            if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                if let Some(tree) = val["tree"].as_object() {
                    for (svc, node) in tree {
                        if svc.starts_with('$') {
                            continue;
                        }
                        if let Some(rel) = node["$path"].as_str() {
                            let full = workspace.join(rel);
                            if full.is_dir() {
                                service_roots.push((svc.clone(), full));
                            }
                        }
                    }
                }
            }
        }
    }
    if service_roots.is_empty() {
        let src = workspace.join("src");
        if src.is_dir() {
            if let Ok(entries) = fs::read_dir(&src) {
                for ent in entries.flatten() {
                    let p = ent.path();
                    if p.is_dir() {
                        if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                            service_roots.push((name.to_string(), p));
                        }
                    }
                }
            }
        }
    }

    let filter_set: HashSet<String> = filter_services
        .iter()
        .map(|s| s.to_ascii_lowercase())
        .collect();
    let mut out = Vec::new();
    for (svc, root) in service_roots {
        if !filter_set.is_empty() && !filter_set.contains(&svc.to_ascii_lowercase()) {
            continue;
        }
        walk_luau_dir(&root, &mut vec![svc], &mut out)?;
    }
    Ok(out)
}

fn walk_luau_dir(
    dir: &Path,
    prefix: &mut Vec<String>,
    out: &mut Vec<LocalScript>,
) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| e.to_string())?;
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if path.is_dir() {
            prefix.push(name.to_string());
            walk_luau_dir(&path, prefix, out)?;
            prefix.pop();
        } else if let Some((stem, class_name)) = parse_luau_filename(name) {
            let source = fs::read_to_string(&path).map_err(|e| e.to_string())?;
            let mut segments = prefix.clone();
            if stem != "init" {
                segments.push(stem.to_string());
            }
            if segments.len() >= 2 {
                out.push(LocalScript {
                    segments,
                    class_name: class_name.to_string(),
                    source,
                });
            }
        }
    }
    Ok(())
}

pub fn parse_luau_filename(name: &str) -> Option<(&str, &'static str)> {
    if let Some(stem) = name.strip_suffix(".server.luau").or_else(|| name.strip_suffix(".server.lua")) {
        Some((stem, "Script"))
    } else if let Some(stem) = name.strip_suffix(".client.luau").or_else(|| name.strip_suffix(".client.lua")) {
        Some((stem, "LocalScript"))
    } else if let Some(stem) = name.strip_suffix(".luau").or_else(|| name.strip_suffix(".lua")) {
        Some((stem, "ModuleScript"))
    } else {
        None
    }
}

fn count_local_luau_scripts(workspace: &Path) -> usize {
    collect_local_scripts(workspace, &[])
        .map(|v| v.len())
        .unwrap_or(0)
}

fn sanitize_segment(seg: &str) -> String {
    seg.chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            _ => c,
        })
        .collect()
}

fn lua_string_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0' => out.push_str("\\0"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

fn extract_json_payload(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        return trimmed;
    }
    // Roblox MCP execute_luau sometimes wraps return values in quotes or prefixes logs
    if let Some(start) = trimmed.find('{') {
        if let Some(end) = trimmed.rfind('}') {
            if end > start {
                return &trimmed[start..=end];
            }
        }
    }
    trimmed
}

fn split_utf8_chunks(s: &str, max_bytes: usize) -> Vec<&str> {
    if s.is_empty() {
        return vec![""];
    }
    let mut chunks = Vec::new();
    let mut start = 0;
    while start < s.len() {
        let mut end = (start + max_bytes).min(s.len());
        while end > start && !s.is_char_boundary(end) {
            end -= 1;
        }
        chunks.push(&s[start..end]);
        start = end;
    }
    chunks
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<usize, String> {
    fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    let mut count = 0usize;
    for ent in fs::read_dir(src).map_err(|e| e.to_string())?.flatten() {
        let path = ent.path();
        let target = dst.join(ent.file_name());
        if path.is_dir() {
            count += copy_dir_recursive(&path, &target)?;
        } else {
            fs::copy(&path, &target).map_err(|e| e.to_string())?;
            count += 1;
        }
    }
    Ok(count)
}

pub fn setup(app: &AppHandle) {
    app.manage(GojoState::default());
}

pub fn shutdown(app: &AppHandle) {
    if let Some(state) = app.try_state::<GojoState>() {
        state.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_studio_info_with_null_or_missing_name() {
        // Exact payload Roblox MCP returns while a place is still loading.
        let null_name: StudioInfo =
            serde_json::from_str(r#"{"id":"69ecdd08-ff50-4bad-a662-6118e534a6d4","name":null}"#)
                .unwrap();
        assert_eq!(null_name.id, "69ecdd08-ff50-4bad-a662-6118e534a6d4");
        assert_eq!(null_name.name, "");

        let missing_name: StudioInfo = serde_json::from_str(r#"{"id":"abc"}"#).unwrap();
        assert_eq!(missing_name.name, "");

        let named: StudioInfo =
            serde_json::from_str(r#"{"id":"abc","name":"Sun City RP"}"#).unwrap();
        assert_eq!(named.name, "Sun City RP");
    }

    #[test]
    fn maps_luau_extensions_and_snapshots_cleanly() {
        assert_eq!(parse_luau_filename("Main.server.luau"), Some(("Main", "Script")));
        assert_eq!(parse_luau_filename("HUD.client.luau"), Some(("HUD", "LocalScript")));
        assert_eq!(parse_luau_filename("Utils.luau"), Some(("Utils", "ModuleScript")));
        assert_eq!(parse_luau_filename("README.md"), None);

        let dir = std::env::temp_dir().join("velum-gojo-unit-test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src/ServerScriptService/Boot")).unwrap();
        fs::write(dir.join("src/ServerScriptService/Boot/init.server.luau"), "print('hi')").unwrap();
        let scripts = collect_local_scripts(&dir, &[]).unwrap();
        assert_eq!(scripts.len(), 1);
        assert_eq!(scripts[0].segments, vec!["ServerScriptService", "Boot"]);
        assert_eq!(scripts[0].class_name, "Script");

        let st = GojoState::default();
        let snap = st.snapshot_scripts(&dir, "pre-sync").unwrap();
        assert_eq!(snap["files"].as_u64(), Some(1));
        let _ = fs::remove_dir_all(&dir);
    }
}
