//! In-process Google Colab & Jupyter MCP tool bridge (`colab_*`).
//!
//! Exposes VelumCode's live Node.js `ExtHostManager` (running `Google.colab`)
//! and workspace `.ipynb` notebook operations to every AI provider CLI via
//! `velum_code_lib::tool_bridge`.
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};

use crate::ext_host::{self, ExtHostManager};
use crate::extensions;
use crate::jupyter::{self, MimeBundle, NotebookOutput};
use crate::notebook::{self, CellKind, NotebookCellData, NotebookDoc};

const MAX_UPLOAD_BYTES: u64 = 24 * 1024 * 1024;
const MAX_SCRIPT_BYTES: u64 = 256 * 1024;
const MAX_EXEC_OUTPUT_CHARS: usize = 32_768;

#[derive(Clone, Debug)]
struct ServerRef {
    collection_id: String,
    server_id: String,
    label: String,
}

/// Thread-safe controller backing all `colab_*` MCP tools for the desktop app.
pub struct ColabMcpBridge {
    ext_host: Arc<ExtHostManager>,
    active_server: Mutex<Option<(String, String)>>,
}

impl ColabMcpBridge {
    pub fn new(ext_host: Arc<ExtHostManager>) -> Arc<Self> {
        Arc::new(Self {
            ext_host,
            active_server: Mutex::new(None),
        })
    }

    /// Syncs the default server used by MCP tools when the user attaches a
    /// Colab / Jupyter runtime in the GPUI Colab Hub or Kernel Picker.
    pub fn set_active_server(&self, collection_id: String, server_id: String) {
        if let Ok(mut slot) = self.active_server.lock() {
            *slot = Some((collection_id, server_id));
        }
    }

    pub fn clear_active_server(&self) {
        if let Ok(mut slot) = self.active_server.lock() {
            *slot = None;
        }
    }

    pub fn into_handler(self: &Arc<Self>) -> crate::backend::ColabHandler {
        let this = self.clone();
        Arc::new(move |name: &str, workspace: &Path, args: &Value| {
            this.handle(name, workspace, args)
        })
    }

    pub fn handle(&self, name: &str, workspace: &Path, args: &Value) -> Result<Value, String> {
        match name {
            "colab_status" => self.tool_status(),
            "colab_connect" => self.tool_connect(args),
            "colab_remove_server" => self.tool_remove_server(args),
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

    fn ensure_colab_activated(&self) -> Result<bool, String> {
        let installed = extensions::load_installed();
        let mut colab_installed = false;
        let mut runtime_exts = Vec::new();
        for ext in installed {
            if !ext.enabled {
                continue;
            }
            if ext.id.eq_ignore_ascii_case("google.colab") {
                colab_installed = true;
            }
            if ext.main_entry.is_some() {
                runtime_exts.push(ext);
            }
        }
        // Activate Google.colab first if present, then any other runtime extensions.
        runtime_exts.sort_by_key(|e| !e.id.eq_ignore_ascii_case("google.colab"));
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
                "No Google Colab runtime is currently assigned. Call `colab_connect` first to provision or attach a Colab CPU/GPU/TPU server.".into()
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

    fn tool_status(&self) -> Result<Value, String> {
        let node_available = ext_host::resolve_node_binary().is_some();
        let colab_installed = self.ensure_colab_activated()?;
        let (status, servers) = self.current_servers()?;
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
        Ok(json!({
            "node_available": node_available,
            "google_colab_installed": colab_installed,
            "active_server": active_json,
            "servers": status.get("servers").cloned().unwrap_or_else(|| json!([])),
            "commands": status.get("commands").cloned().unwrap_or_else(|| json!([])),
            "status_bar": status.get("statusBar").cloned().unwrap_or_else(|| json!([])),
            "extensions": status.get("extensions").cloned().unwrap_or_else(|| json!([])),
        }))
    }

    fn tool_connect(&self, args: &Value) -> Result<Value, String> {
        let colab_installed = self.ensure_colab_activated()?;
        let (status, servers) = self.current_servers()?;
        let requested_id = args.get("server_id").and_then(Value::as_str).map(str::trim);
        let accelerator = args
            .get("accelerator")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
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

        // 1. Re-use an already assigned server when requested or already matching.
        if let Some(req) = requested_id.filter(|s| !s.is_empty()) {
            let found = self.resolve_server(Some(req))?;
            self.set_active_server(found.collection_id.clone(), found.server_id.clone());
            return Ok(json!({
                "connected": true,
                "provisioned_new": false,
                "server": {
                    "collection_id": found.collection_id,
                    "server_id": found.server_id,
                    "label": found.label,
                },
                "status_bar": status.get("statusBar").cloned().unwrap_or_else(|| json!([])),
            }));
        }

        if explicit_cmd.is_none() && !servers.is_empty() {
            if let Some(acc) = accelerator {
                let low = acc.to_ascii_lowercase();
                if let Some(existing) = servers
                    .iter()
                    .find(|s| s.label.to_ascii_lowercase().contains(&low))
                {
                    self.set_active_server(
                        existing.collection_id.clone(),
                        existing.server_id.clone(),
                    );
                    return Ok(json!({
                        "connected": true,
                        "provisioned_new": false,
                        "server": {
                            "collection_id": existing.collection_id,
                            "server_id": existing.server_id,
                            "label": existing.label,
                        },
                        "status_bar": status.get("statusBar").cloned().unwrap_or_else(|| json!([])),
                    }));
                }
            } else {
                let first = &servers[0];
                self.set_active_server(first.collection_id.clone(), first.server_id.clone());
                return Ok(json!({
                    "connected": true,
                    "provisioned_new": false,
                    "server": {
                        "collection_id": first.collection_id,
                        "server_id": first.server_id,
                        "label": first.label,
                    },
                    "status_bar": status.get("statusBar").cloned().unwrap_or_else(|| json!([])),
                }));
            }
        }

        // 2. Provision a new Colab server via the extension's Jupyter commandProvider.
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
        } else if accelerator.is_some() {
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

        let auto_pick = build_connect_auto_picks(accelerator, alias);
        let created = self.ext_host.run_jupyter_command_sync(
            &collection_id,
            &cmd_label,
            &auto_pick,
            Duration::from_secs(180),
        )?;

        let Some(srv) = created else {
            return Err("Colab server provisioning was cancelled or did not return a runtime. If a Google sign-in or GPU picker appeared in VelumCode, complete it and retry.".into());
        };
        self.set_active_server(srv.collection_id.clone(), srv.id.clone());
        let post_status = self.ext_host.colab_status_sync().unwrap_or(json!({}));
        Ok(json!({
            "connected": true,
            "provisioned_new": true,
            "server": {
                "collection_id": srv.collection_id,
                "server_id": srv.id,
                "label": srv.label,
            },
            "status_bar": post_status.get("statusBar").cloned().unwrap_or_else(|| json!([])),
        }))
    }

    fn tool_remove_server(&self, args: &Value) -> Result<Value, String> {
        let requested = args
            .get("server_id")
            .and_then(Value::as_str)
            .or_else(|| args.get("label").and_then(Value::as_str));
        let target = self.resolve_server(requested)?;
        let auto_pick = vec![json!({ "kind": "quickPick", "match": target.label })];
        self.ext_host.execute_command_sync(
            "colab.removeServer",
            &[],
            &auto_pick,
            Duration::from_secs(60),
        )?;
        if let Ok(mut slot) = self.active_server.lock() {
            if slot
                .as_ref()
                .is_some_and(|(c, s)| c == &target.collection_id && s == &target.server_id)
            {
                *slot = None;
            }
        }
        Ok(json!({
            "removed": true,
            "server_id": target.server_id,
            "label": target.label,
        }))
    }

    fn tool_exec(&self, workspace: &Path, args: &Value) -> Result<Value, String> {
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
                        "Script '{rel}' exceeds {} KiB; upload it with `colab_upload_file` and run it via `!python /content/...`.",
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
        let timeout_sec = args
            .get("timeout_sec")
            .and_then(Value::as_u64)
            .unwrap_or(120);
        let background = args
            .get("background")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut res = self.ext_host.execute_jupyter_sync(
            &server.collection_id,
            &server.server_id,
            &code,
            timeout_sec.saturating_mul(1000),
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
        let job_id = args
            .get("job_id")
            .and_then(Value::as_str)
            .ok_or("Missing required argument: job_id")?;
        self.ext_host.jupyter_job_status_sync(job_id)
    }

    fn tool_interrupt(&self, args: &Value) -> Result<Value, String> {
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
            notebook::decode_base64(content_str)
                .ok_or("Colab server returned invalid base64 file content.")?
        } else {
            content_str.as_bytes().to_vec()
        };
        if let Some(parent) = local_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Failed creating local directory: {e}"))?;
        }
        std::fs::write(&local_path, &bytes)
            .map_err(|e| format!("Failed writing local file '{local_rel}': {e}"))?;
        Ok(json!({
            "downloaded": true,
            "remote_path": remote_path,
            "local_path": local_rel,
            "bytes_written": bytes.len(),
            "server_id": server.server_id,
        }))
    }

    fn tool_delete_file(&self, args: &Value) -> Result<Value, String> {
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

fn build_connect_auto_picks(accelerator: Option<&str>, alias: Option<&str>) -> Vec<Value> {
    let mut picks = Vec::new();
    if let Some(acc) = accelerator {
        let up = acc.to_ascii_uppercase();
        if up == "CPU" || up == "NONE" {
            picks.push(json!({ "kind": "quickPick", "match": "CPU" }));
        } else if up.contains("TPU")
            || up.starts_with("V2")
            || up.starts_with("V5")
            || up.starts_with("V6")
        {
            picks.push(json!({ "kind": "quickPick", "match": "TPU" }));
            if up != "TPU" {
                picks.push(json!({ "kind": "quickPick", "match": acc }));
            }
        } else {
            picks.push(json!({ "kind": "quickPick", "match": "GPU" }));
            if up != "GPU" {
                picks.push(json!({ "kind": "quickPick", "match": acc }));
            }
        }
    }
    // Accept alias input box with custom alias or default generated name.
    picks.push(json!({ "kind": "inputBox", "value": alias.unwrap_or("") }));
    picks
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
        // Verify the deepest existing ancestor stays inside workspace root.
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
    fn notebook_read_and_edit_roundtrip() {
        let dir = std::env::temp_dir().join(format!("velum-colab-mcp-nb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (host, _rx) = ExtHostManager::new(dir.clone());
        let bridge = ColabMcpBridge::new(host);

        let created = bridge
            .handle(
                "colab_notebook_edit",
                &dir,
                &json!({
                    "path": "demo.ipynb",
                    "action": "create",
                    "cell_type": "code",
                    "source": "x = 40 + 2\nprint(x)"
                }),
            )
            .expect("create notebook");
        assert_eq!(created["cell_count"], 1);

        bridge
            .handle(
                "colab_notebook_edit",
                &dir,
                &json!({
                    "path": "demo.ipynb",
                    "action": "add",
                    "cell_type": "markdown",
                    "source": "# Results"
                }),
            )
            .expect("add markdown cell");

        let read = bridge
            .handle(
                "colab_notebook_read",
                &dir,
                &json!({ "path": "demo.ipynb", "include_outputs": true }),
            )
            .expect("read notebook");
        assert_eq!(read["cell_count"], 2);
        assert_eq!(read["cells"][0]["cell_type"], "code");
        assert_eq!(read["cells"][1]["cell_type"], "markdown");
        assert_eq!(read["cells"][1]["source"], "# Results");

        bridge
            .handle(
                "colab_notebook_edit",
                &dir,
                &json!({
                    "path": "demo.ipynb",
                    "action": "replace",
                    "index": 0,
                    "source": "print('updated')"
                }),
            )
            .expect("replace cell");

        let read2 = bridge
            .handle(
                "colab_notebook_read",
                &dir,
                &json!({ "path": "demo.ipynb" }),
            )
            .expect("re-read notebook");
        assert_eq!(read2["cells"][0]["source"], "print('updated')");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn connect_auto_picks_match_gpu_tpu_and_cpu() {
        let gpu = build_connect_auto_picks(Some("T4"), Some("train-t4"));
        assert_eq!(gpu[0]["match"], "GPU");
        assert_eq!(gpu[1]["match"], "T4");
        assert_eq!(gpu[2]["value"], "train-t4");

        let tpu = build_connect_auto_picks(Some("v5e-1"), None);
        assert_eq!(tpu[0]["match"], "TPU");
        assert_eq!(tpu[1]["match"], "v5e-1");

        let cpu = build_connect_auto_picks(Some("CPU"), None);
        assert_eq!(cpu[0]["match"], "CPU");
    }
}
