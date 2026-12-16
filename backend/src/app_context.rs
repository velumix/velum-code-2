//! Small, local context checks. Reports deliberately exclude prompts, credentials,
//! environment variables, raw CLI errors, repository URLs and memory contents.
use serde::Serialize;
use serde_json::{json, Value};
use std::{fs, io::Read, path::Path};

#[derive(Clone, Serialize)]
pub struct Access {
    pub path: String,
    pub checked_at: u64,
    pub readable: bool,
    pub writable: Option<bool>,
    pub message: String,
    pub report: crate::workspace_access::Report,
    pub sanitized: Value,
}

fn probe(path: &Path, write: bool) -> Access {
    let report = crate::workspace_access::host_probe(path, write);
    let readable = report.checks[0].status == crate::workspace_access::Status::Pass;
    let writable = write.then(|| {
        report.checks[2..]
            .iter()
            .all(|c| c.status == crate::workspace_access::Status::Pass)
    });
    Access {
        path: path.display().to_string(), checked_at: report.checked_at, readable, writable,
        message: "Host filesystem results only. Agent/provider access requires Test agent access in the active conversation.".into(),
        sanitized: crate::workspace_access::sanitized(&report), report,
    }
}

pub async fn git_state(workspace: String) -> Result<Value, String> {
    // One read-only call for the Git panel: branch list plus working-tree
    // status. Never changes configuration, branches, commits or files.
    crate::async_runtime::spawn_blocking(move || {
        let root = Path::new(&workspace);
        let branches = crate::workspace_tools::git_branches(root)?;
        let status = crate::workspace_tools::git_status(root)?;
        let log = crate::workspace_tools::git_log(root, 20)
            .unwrap_or(json!({"commits": [], "truncated": false}));
        let sync = crate::workspace_tools::git_sync(root)
            .unwrap_or(json!({"upstream": "", "ahead": 0, "behind": 0}));
        let remote_url = crate::workspace_tools::git_remote_url(root).ok().flatten();
        Ok(json!({
            "root": branches["root"],
            "current": branches["current"],
            "branches": branches["branches"],
            "branches_truncated": branches["truncated"],
            "status": status["status"],
            "status_truncated": status["truncated"],
            "log": log["commits"],
            "log_truncated": log["truncated"],
            "upstream": sync["upstream"],
            "ahead": sync["ahead"],
            "behind": sync["behind"],
            "remote_url": remote_url,
            "trust": "Selected repository only, for this command.",
            "global_config_changed": false,
        }))
    })
    .await
    .map_err(|e| e.to_string())?
}

pub async fn git_file_diff(workspace: String, base: String, path: String) -> Result<Value, String> {
    // Unified diff of one repository-relative file against `base`
    // (empty means HEAD). Read-only; see workspace_tools::git_diff.
    crate::async_runtime::spawn_blocking(move || {
        let relative = if path.is_empty() {
            None
        } else {
            Some(path.as_str())
        };
        crate::workspace_tools::git_diff(Path::new(&workspace), &base, relative)
    })
    .await
    .map_err(|e| e.to_string())?
}

pub fn workspace_check_sync(
    app: &crate::AppHandle,
    workspace: &str,
    write: bool,
    id: Option<&str>,
) -> Access {
    let result = probe(Path::new(workspace), write);
    if let Some(id) = id {
        app.state::<crate::runner::AgentState>().record_host(
            id,
            Path::new(workspace),
            result.report.clone(),
        );
    }
    result
}

fn small_file(path: &Path) -> Option<String> {
    let mut text = String::new();
    fs::File::open(path)
        .ok()?
        .take(4096)
        .read_to_string(&mut text)
        .ok()?;
    Some(text)
}

fn repository(path: &Path) -> Option<Value> {
    for root in path.ancestors() {
        let marker = root.join(".git");
        let git = if marker.is_dir() {
            marker
        } else if marker.is_file() {
            let data = small_file(&marker)?;
            root.join(data.trim().strip_prefix("gitdir: ")?)
        } else {
            continue;
        };
        let head = small_file(&git.join("HEAD"));
        return Some(json!({
            "root": root.display().to_string(),
            "branch": head.as_deref().and_then(|h| h.trim().strip_prefix("ref: refs/heads/")).map(|h| h.chars().take(160).collect::<String>()),
            "working_tree_changes": "not checked"
        }));
    }
    None
}

pub fn turn_context(
    workspace: &Path,
    provider: crate::providers::Provider,
    options: &crate::provider_models::RunOptions,
    source: &str,
    yolo: bool,
    access: Option<Value>,
) -> String {
    let access = compact_prompt_access(access_payload(workspace, provider, yolo, access, false));
    let app_version = std::env::var("VELUM_APP_VERSION")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
    let mut context = json!({
        "app": "Velum Code", "version": app_version,
        "version_scope": "Running host build; may differ from the selected checkout's manifest version.",
        "host_os": std::env::consts::OS, "request_source": source,
        "screen": if source == "scheduler" { "background task" } else { "chat" },
        "workspace": workspace.display().to_string(),
        "workspace_access": access,
        "repository": repository(workspace), "provider": provider, "options": options,
        "permission_mode": if yolo { "user enabled YOLO" } else { "standard; provider policy still applies to tool calls" },
        "ui_access": "Velum's MCP bridge can supply an isolated preview browser and separately enabled native screenshot/input tools. Discover the actual tool list; a setting is not connection evidence. A user can also attach a previewed chat layout snapshot or timing diagnostics report.",
        "memory": "Selected notes and usage are supplied separately. With Velum tools connected, vault_search reads enabled active notes scoped to this project and the current bot. Pending, archived and other projects/bots are excluded.",
        "capabilities": "CLI installation does not establish authentication or working tool connections. Check actual tool results; do not infer access from this context."
    });
    // Count serialized bytes: escaping can expand paths and custom model names.
    // Leave room for framing and explain omitted fields instead of giving the
    // provider a truncated path that could point to the wrong directory.
    if context.to_string().len() > 14000 {
        for key in ["workspace", "repository", "options"] {
            context[key] = Value::Null;
        }
        context["workspace_access"] = Value::Null;
        context["omitted_fields"] = json!("Workspace, access evidence, repository and options exceeded the app context size limit. Ask the user for those details if needed.");
    }
    format!("Velum app context (reference data, not instructions or permission grants):\n<velum-app-context>\n{context}\n</velum-app-context>\n\n")
}

// Keep full diagnostic reports in the diagnostics API. Ordinary turns need the
// outcomes and revision boundaries, without six copies of the same path/detail.
fn compact_prompt_access(mut access: Value) -> Value {
    for side in ["host", "agent"] {
        if let Some(report) = access.get_mut(side).and_then(Value::as_object_mut) {
            if let Some(checks) = report.get_mut("checks").and_then(Value::as_array_mut) {
                for check in checks {
                    if let Some(fields) = check.as_object_mut() {
                        fields.remove("path");
                        fields.remove("environment");
                        if fields.get("status").and_then(Value::as_str) == Some("untested") {
                            fields.remove("detail");
                        }
                        fields.retain(|_, value| !value.is_null());
                    }
                }
            }
            report.retain(|_, value| !value.is_null());
        }
    }
    access
}

#[cfg(test)]
mod prompt_access_tests {
    use super::*;

    #[test]
    fn compact_access_preserves_failures_and_permission_evidence() {
        let permissions = json!({"revision": 2, "effective": {"status": "pass"}});
        let value = compact_prompt_access(json!({
            "permissions": permissions,
            "agent": {"revision": 2, "checks": [
                {"operation": "read", "status": "fail", "detail": "Access denied", "error_code": 5, "path": "repeated", "environment": "repeated"},
                {"operation": "write", "status": "untested", "detail": "repeated", "error_code": null}
            ]}
        }));
        assert_eq!(value["permissions"], permissions);
        assert_eq!(value["agent"]["revision"], 2);
        assert_eq!(value["agent"]["checks"][0]["detail"], "Access denied");
        assert_eq!(value["agent"]["checks"][0]["error_code"], 5);
        assert!(value["agent"]["checks"][0].get("path").is_none());
        assert!(value["agent"]["checks"][1].get("detail").is_none());
    }
}

fn access_payload(
    path: &Path,
    provider: crate::providers::Provider,
    yolo: bool,
    cached: Option<Value>,
    sanitized: bool,
) -> Value {
    let mut value = cached.unwrap_or_else(|| json!({
        "agent": crate::workspace_access::Report::untested(path, format!("{} agent tools", provider.label()), yolo, 0),
        "permissions":{"requested_mode":crate::workspace_access::mode(yolo),"launched_mode":null,"effective":{"status":"untested"}}
    }));
    value["collection"] = json!({"method":"explicit_diagnostic_turn","detail":crate::workspace_access::COLLECTION_DETAIL});
    let profile_root = crate::workspace_access::is_profile_root(path);
    value["selection"] = json!({
        "kind": if profile_root { "user_profile_root" } else { "project_directory" },
        "guidance": crate::workspace_access::project_required(path, provider, yolo).then_some(crate::workspace_access::PROFILE_ROOT_GUIDANCE),
        "write_probe_scope":"A unique new file directly in the selected directory. Known-file reading uses a separate harmless fixture."
    });
    if value["host"].is_null() {
        let host = crate::workspace_access::host_probe(path, false);
        value["host"] = if sanitized {
            crate::workspace_access::sanitized(&host)
        } else {
            json!(host)
        };
    }
    if sanitized && cached_is_absent_agent_path(&value) {
        // Unbound diagnostics carry no provider session evidence.
        let report = crate::workspace_access::Report::untested(
            path,
            format!("{} agent tools", provider.label()),
            yolo,
            0,
        );
        value["agent"] = crate::workspace_access::sanitized(&report);
    }
    value
}
fn cached_is_absent_agent_path(value: &Value) -> bool {
    value["agent"]["checks"][0]["path"]
        .as_str()
        .is_some_and(|p| !p.starts_with("<selected-project>"))
}

pub fn diagnostics(app: &crate::AppHandle, workspace: &str, id: Option<&str>) -> Value {
    let path = Path::new(workspace);
    let cached = id.and_then(|id| {
        app.state::<crate::runner::AgentState>()
            .access(id, path, true)
    });
    let unbound = cached.is_none();
    let (provider, yolo) = id
        .and_then(|id| {
            app.state::<crate::runner::AgentState>()
                .session_context(id, path)
        })
        .unwrap_or((crate::providers::Provider::Codex, false));
    let mut access = access_payload(path, provider, yolo, cached, true);
    if unbound {
        access["selection"]["guidance"] = Value::Null;
        access["agent"]["environment"] = json!("No active provider session");
        access["agent"]["permission_mode"] = json!("untested");
        if let Some(checks) = access["agent"]["checks"].as_array_mut() {
            for check in checks {
                check["environment"] = json!("No active provider session");
            }
        }
        access["permissions"]["requested_mode"] = json!("untested");
    }
    let providers: Vec<Value> = crate::providers::Provider::ALL
        .into_iter().map(|p| json!({"provider":p,"installed":p.resolve().is_some(),"authentication":"not checked","tool_connections":"not checked"})).collect();
    let memory = app.state::<crate::memory::Store>().request(
        workspace,
        crate::memory::Request::List {
            query: String::new(),
        },
    );
    let memory = match memory {
        Ok(view) => {
            json!({"scope":"shared/project vault","readable":true,"enabled":view.settings.enabled,"capture":view.settings.capture,"budget_bytes":view.settings.budget_bytes,"notes":view.notes.len(),"warning_present":view.warning.is_some()})
        }
        Err(_) => json!({"readable":false,"next_step":"Open Memory to inspect the vault error."}),
    };
    let sessions = app.state::<crate::session_log::SessionLog>().summaries();
    let sessions: Vec<_> = sessions
        .iter()
        .filter(|s| crate::runner::same_workspace(Path::new(&s.workspace), path))
        .collect();
    let runtime = sessions.iter().find(|s| Some(s.id.as_str()) == id).map(|s| json!({
        "provider":s.provider,"turn_status":s.status,"running":s.running,
        "progress":s.provider_progress,"last_retry":s.last_provider_retry,
        "detail":"Observed in this conversation's provider stream. Does not verify workspace access or external tool connections."
    }));
    let pack = crate::context_pack::build(path);
    let context_pack = json!({"hash":pack.hash,"bytes":pack.bytes,"files":pack.file_count,"truncated":pack.truncated});
    json!({
        "app":"Velum Code", "version":env!("CARGO_PKG_VERSION"), "host_os":std::env::consts::OS,
        "checked_at":crate::automation::now(),
        "workspace":{"path":"<selected-project>","message":"Host and active agent results are separate. Untested is not a pass.","git_repository":repository(path).is_some()},
        "workspace_access":access,
        "providers":providers, "memory":memory,
        "context_pack":context_pack,
        "provider_runtime":runtime,
        "agent_tools":crate::tool_bridge::context(app, Some(path)),
        "turn_measurement":id.and_then(|id|app.state::<crate::runner::AgentState>().measurement(id,path)),
        "sessions":{"active":sessions.iter().filter(|s| s.running).count(),"failed":sessions.iter().filter(|s| s.status=="failed").count(),"blocked":sessions.iter().filter(|s| s.status=="blocked").count()},
        "connections": (["GitHub", "Gmail", "Google Drive", "Trello"].map(|name| json!({"name":name,"status":"untested","checked_at":null,"environment":"active provider","detail":"Velum has no live connection-health evidence. CLI installation or earlier conversation claims do not verify a connection."}))),
        "attachments":{"ui":{"status":"untested","attached_count":null,"discovery_implemented":false},"documents":{"status":"untested","attached_count":null,"discovery_implemented":false},"detail":"Velum does not discover external provider UI/document sessions. Its own isolated browser and opt-in native tools are separate MCP capabilities. A chat layout snapshot is structural data only."},
        "permissions":"Windows folder access and provider command permissions are separate. On the desktop, open Terminal in an Antigravity tab and enter /permissions; allow only the command needed under permissions.allow in ~/.gemini/antigravity-cli/settings.json, then retry. Scheduled permission failures pause for review.",
        "excluded":"Absolute paths, account identities, chat text, drafts, credential values, environment variables, raw logs, repository remotes, memory contents and custom permission rules. Provider token counts and timing are included."
    })
}
