use super::*;

#[derive(Default, Deserialize)]
pub(super) struct ProjectsQuery {
    #[serde(default)]
    path: Option<String>,
}

pub(super) async fn projects(
    State(state): State<WebState>,
    headers: HeaderMap,
    Query(query): Query<ProjectsQuery>,
) -> ApiResult {
    authenticate(&state, &headers, false)?;
    let app = state
        .app
        .as_ref()
        .ok_or_else(|| bad("Desktop unavailable."))?
        .clone();
    let requested = query.path;
    let payload = crate::async_runtime::spawn_blocking(move || -> Result<Value, String> {
        let mut active_counts: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        let mut seen = std::collections::HashSet::new();
        let mut recent: Vec<Value> = Vec::new();

        let summaries = app.state::<SessionLog>().summaries();
        for s in &summaries {
            if let Some(canon) = clean_existing_dir(&s.workspace) {
                let display = strip_verbatim(&canon);
                *active_counts.entry(path_key(&display)).or_insert(0) += 1;
            }
        }

        let mut push_recent = |canon: std::path::PathBuf| -> usize {
            if recent.len() >= 24 {
                return recent.len();
            }
            let display = strip_verbatim(&canon);
            let key = path_key(&display);
            if !seen.insert(key.clone()) {
                return recent.len();
            }
            let active = active_counts.get(&key).copied().unwrap_or(0);
            let is_git = canon.join(".git").exists();
            let parent = canon.parent().map(strip_verbatim).unwrap_or_default();
            recent.push(json!({
                "path": display,
                "name": folder_name(&canon),
                "parent": parent,
                "is_git": is_git,
                "active_sessions": active,
            }));
            recent.len()
        };

        for s in &summaries {
            if let Some(canon) = clean_existing_dir(&s.workspace) {
                push_recent(canon);
            }
        }
        for ws in app
            .state::<crate::history::HistoryState>()
            .recent_workspaces()
        {
            if let Some(canon) = clean_existing_dir(&ws) {
                push_recent(canon);
            }
        }
        for job in app.state::<crate::automation::Store>().view().snapshot.jobs {
            if let Some(canon) = clean_existing_dir(&job.workspace) {
                push_recent(canon);
            }
        }

        let mut quick_roots: Vec<Value> = Vec::new();
        let mut seen_roots = std::collections::HashSet::new();
        let mut add_root = |label: &str, dir: std::path::PathBuf| {
            if let Ok(canon) = dir.canonicalize() {
                if canon.is_dir() {
                    let display = strip_verbatim(&canon);
                    if seen_roots.insert(path_key(&display)) {
                        quick_roots.push(json!({ "name": label, "path": display }));
                    }
                }
            }
        };
        if let Some(home) = user_home_dir() {
            for (label, rel) in [
                ("OneDrive Desktop", "OneDrive/Desktop"),
                ("Desktop", "Desktop"),
                ("Projects", "Projects"),
                ("Repos", "source/repos"),
                ("Documents", "Documents"),
            ] {
                let candidate = home.join(rel);
                if candidate.is_dir() {
                    add_root(label, candidate.clone());
                    // Discover immediate git repositories as convenient recent shortcuts.
                    if let Ok(entries) = std::fs::read_dir(&candidate) {
                        for entry in entries.flatten().take(40) {
                            let p = entry.path();
                            if p.is_dir() && p.join(".git").exists() {
                                if let Ok(canon) = p.canonicalize() {
                                    if push_recent(canon) >= 24 {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            add_root("Home", home);
        }

        let roots = allowed_browse_roots(&app);
        let mut current_path: Option<String> = None;
        let mut parent_path: Option<String> = None;
        let mut folders: Vec<Value> = Vec::new();

        if let Some(raw_path) = requested
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let canon = clean_existing_dir(raw_path)
                .ok_or_else(|| "Folder was not found on your desktop.".to_string())?;
            if !path_within_roots(&canon, &roots) {
                return Err("Folder browsing is limited to your user project folders.".into());
            }
            current_path = Some(strip_verbatim(&canon));
            if let Some(parent) = canon.parent() {
                if let Ok(p_canon) = parent.canonicalize() {
                    if path_within_roots(&p_canon, &roots) && p_canon != canon {
                        parent_path = Some(strip_verbatim(&p_canon));
                    }
                }
            }
            let skip = [
                "node_modules",
                "target",
                "appdata",
                "$recycle.bin",
                "system volume information",
                "__pycache__",
                "dist",
                "build",
            ];
            let mut found: Vec<(bool, String, Value)> = Vec::new();
            if let Ok(entries) = std::fs::read_dir(&canon) {
                for entry in entries.flatten() {
                    let Ok(ft) = entry.file_type() else { continue };
                    if !ft.is_dir() || ft.is_symlink() {
                        continue;
                    }
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if name.starts_with('.') || skip.contains(&name.to_lowercase().as_str()) {
                        continue;
                    }
                    let Ok(child_canon) = entry.path().canonicalize() else {
                        continue;
                    };
                    if !path_within_roots(&child_canon, &roots) {
                        continue;
                    }
                    let display = strip_verbatim(&child_canon);
                    let is_git = child_canon.join(".git").exists();
                    let active = active_counts.get(&path_key(&display)).copied().unwrap_or(0);
                    found.push((
                        !is_git,
                        name.to_lowercase(),
                        json!({
                            "path": display,
                            "name": name,
                            "is_git": is_git,
                            "active_sessions": active,
                        }),
                    ));
                    if found.len() >= 120 {
                        break;
                    }
                }
            }
            found.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            folders = found.into_iter().map(|(_, _, v)| v).collect();
        }

        Ok(json!({
            "recent": recent,
            "roots": quick_roots,
            "current_path": current_path,
            "parent_path": parent_path,
            "folders": folders,
        }))
    })
    .await
    .map_err(|e| bad(e.to_string()))?
    .map_err(bad)?;
    Ok(Json(payload))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NewSessionRequest {
    workspace: String,
    #[serde(default)]
    provider: Option<crate::providers::Provider>,
    #[serde(default)]
    bot_id: Option<String>,
}

pub(super) async fn new_session(
    State(state): State<WebState>,
    headers: HeaderMap,
    Json(body): Json<NewSessionRequest>,
) -> ApiResult {
    authenticate(&state, &headers, true)?;
    let app = state
        .app
        .as_ref()
        .ok_or_else(|| bad("Desktop unavailable."))?;
    let canon = clean_existing_dir(&body.workspace)
        .ok_or_else(|| bad("Choose an existing project folder on your desktop."))?;
    let roots = allowed_browse_roots(app);
    if !path_within_roots(&canon, &roots) {
        return Err(bad(
            "Choose a project folder inside your user directory or an open workspace.",
        ));
    }
    let workspace = strip_verbatim(&canon);

    let sessions = app.state::<SessionLog>().summaries();
    if sessions.len() >= 32 {
        return Err(bad(
            "Close a desktop conversation before starting another one.",
        ));
    }

    let bot_profile = if let Some(bot_id) = body
        .bot_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let profile = app.state::<crate::bots::Store>().get(bot_id).map_err(bad)?;
        if !profile.enabled {
            return Err(bad("This bot is disabled."));
        }
        Some(profile)
    } else {
        None
    };

    let provider = bot_profile
        .as_ref()
        .map(|p| p.provider)
        .or(body.provider)
        .unwrap_or(crate::providers::Provider::Muse);

    let tab = uuid::Uuid::new_v4().to_string();
    app.emit(
        "remote-chat-open",
        json!({
            "tab_id": tab,
            "workspace": workspace,
            "provider": provider,
            "bot": bot_profile,
        }),
    )
    .map_err(|e| bad(e.to_string()))?;

    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if let Some(session) = app
            .state::<SessionLog>()
            .summaries()
            .into_iter()
            .find(|s| s.id.starts_with(&format!("{tab}-agent-")))
        {
            return Ok(Json(json!({"id": session.id})));
        }
    }
    Err(bad("The desktop has not opened the new conversation yet. Check Velum on your desktop before trying again."))
}

#[derive(Deserialize)]
pub(super) struct Cursor {
    #[serde(default)]
    after: u64,
}
pub(super) async fn replay(
    State(state): State<WebState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(cursor): Query<Cursor>,
) -> ApiResult {
    authenticate(&state, &headers, false)?;
    let app = state
        .app
        .as_ref()
        .ok_or_else(|| bad("Desktop unavailable."))?;
    let replay = app
        .state::<SessionLog>()
        .replay(&id, cursor.after)
        .ok_or(ApiError(
            StatusCode::NOT_FOUND,
            "This conversation was closed on the desktop.".into(),
        ))?;
    let mut value = json!(replay);
    value["interactions"] = json!(runner::interactions_snapshot(app, &id).map_err(bad)?);
    Ok(Json(value))
}

pub(super) async fn respond(
    State(state): State<WebState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(decision): Json<crate::interactions::Decision>,
) -> ApiResult {
    authenticate(&state, &headers, true)?;
    let app = state
        .app
        .as_ref()
        .ok_or_else(|| bad("Desktop unavailable."))?;
    let snapshot = runner::respond_interaction(app, &id, decision, "phone")
        .map_err(|message| ApiError(StatusCode::CONFLICT, message))?;
    Ok(Json(json!(snapshot)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Prompt {
    prompt: String,
}
pub(super) async fn send(
    State(state): State<WebState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<Prompt>,
) -> ApiResult {
    authenticate(&state, &headers, true)?;
    if body.prompt.trim().is_empty() || body.prompt.chars().count() > 16_000 {
        return Err(bad("Enter a message of up to 16,000 characters."));
    }
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    let yolo = runner::session_yolo(&app, &id);
    let result = crate::async_runtime::spawn_blocking(move || {
        runner::agent_send(
            app.clone(),
            app.state::<runner::AgentState>(),
            id,
            body.prompt,
            yolo,
            Some(true),
        )
    })
    .await
    .map_err(|e| bad(e.to_string()))?
    .map_err(|e| ApiError(StatusCode::CONFLICT, e))?;
    Ok(Json(json!(result)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SteerBody {
    message: String,
}
pub(super) async fn steer(
    State(state): State<WebState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<SteerBody>,
) -> ApiResult {
    authenticate(&state, &headers, true)?;
    let msg = body.message.trim();
    if msg.is_empty() || msg.chars().count() > 8_000 {
        return Err(bad("Enter a steering note of up to 8,000 characters."));
    }
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    crate::headless::steer_session(&app, &id, msg.to_owned()).map_err(bad)?;
    Ok(Json(json!({ "ok": true })))
}

pub(super) async fn routines_get(State(state): State<WebState>, headers: HeaderMap) -> ApiResult {
    authenticate(&state, &headers, false)?;
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    let snap = crate::headless::routines_snapshot(&app);
    let running = crate::headless::routines_running_ids(&app);
    Ok(Json(json!({
        "routines": snap.routines,
        "runs": snap.runs,
        "running_ids": running,
        "enabled": snap.enabled,
    })))
}

#[derive(Deserialize)]
pub(super) struct RoutineRunBody {
    id: String,
}
pub(super) async fn routines_run(
    State(state): State<WebState>,
    headers: HeaderMap,
    Json(body): Json<RoutineRunBody>,
) -> ApiResult {
    authenticate(&state, &headers, true)?;
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    let out = crate::headless::run_routine_now(&app, &body.id).map_err(bad)?;
    Ok(Json(out))
}
pub(super) async fn routines_stop(
    State(state): State<WebState>,
    headers: HeaderMap,
    Json(body): Json<RoutineRunBody>,
) -> ApiResult {
    authenticate(&state, &headers, true)?;
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    let out = crate::headless::stop_routine(&app, &body.id).map_err(bad)?;
    Ok(Json(out))
}

pub(super) async fn market_get(State(state): State<WebState>, headers: HeaderMap) -> ApiResult {
    authenticate(&state, &headers, false)?;
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    let items = crate::headless::market_catalog(&app);
    Ok(Json(json!({ "items": items, "count": items.len() })))
}

#[derive(Deserialize)]
pub(super) struct MarketInstallBody {
    item_id: String,
    #[serde(default)]
    workspace: String,
}
pub(super) async fn market_install(
    State(state): State<WebState>,
    headers: HeaderMap,
    Json(body): Json<MarketInstallBody>,
) -> ApiResult {
    authenticate(&state, &headers, true)?;
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    let ws = if body.workspace.trim().is_empty() {
        app.state::<SessionLog>()
            .summaries()
            .into_iter()
            .next()
            .map(|s| s.workspace)
            .unwrap_or_default()
    } else {
        body.workspace
    };
    let out = crate::headless::market_install(&app, &body.item_id, &ws).map_err(bad)?;
    Ok(Json(out))
}

pub(super) async fn self_improve_get(
    State(state): State<WebState>,
    headers: HeaderMap,
) -> ApiResult {
    authenticate(&state, &headers, false)?;
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    let snap = crate::headless::self_improve_snapshot(&app);
    Ok(Json(json!(snap)))
}

#[derive(Deserialize)]
pub(super) struct SelfImproveReflectBody {
    #[serde(default)]
    session_id: String,
    #[serde(default)]
    workspace: String,
    #[serde(default)]
    excerpt: String,
}
pub(super) async fn self_improve_reflect(
    State(state): State<WebState>,
    headers: HeaderMap,
    Json(body): Json<SelfImproveReflectBody>,
) -> ApiResult {
    authenticate(&state, &headers, true)?;
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    let ws = if body.workspace.trim().is_empty() {
        app.state::<SessionLog>()
            .summaries()
            .into_iter()
            .next()
            .map(|s| s.workspace)
            .unwrap_or_default()
    } else {
        body.workspace
    };
    let out = crate::headless::self_improve_reflect_now(
        &app,
        body.session_id,
        ws,
        crate::providers::Provider::Codex,
        None,
        body.excerpt,
    )
    .map_err(bad)?;
    Ok(Json(out))
}

#[derive(Default, Deserialize)]
pub(super) struct BeadsQuery {
    #[serde(default)]
    workspace: Option<String>,
}

fn clean_opt(value: Option<String>) -> Option<String> {
    let trimmed = value?.trim().to_owned();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn require_field(value: Option<String>, message: &str) -> Result<String, ApiError> {
    clean_opt(value).ok_or_else(|| bad(message))
}

fn resolve_beads_workspace(
    app: &crate::AppHandle,
    requested: Option<&str>,
) -> Result<String, ApiError> {
    let raw = match requested.map(str::trim).filter(|s| !s.is_empty()) {
        Some(path) => path.to_owned(),
        None => app
            .state::<SessionLog>()
            .summaries()
            .into_iter()
            .find(|s| !s.workspace.trim().is_empty())
            .map(|s| s.workspace)
            .ok_or_else(|| bad("Select a workspace or open a session first."))?,
    };
    let canon = clean_existing_dir(&raw)
        .ok_or_else(|| bad("Workspace folder was not found on your desktop."))?;
    let roots = allowed_browse_roots(app);
    if !path_within_roots(&canon, &roots) {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "Workspace access is limited to your user project folders.".into(),
        ));
    }
    Ok(strip_verbatim(&canon))
}

pub(super) async fn beads_get(
    State(state): State<WebState>,
    headers: HeaderMap,
    Query(query): Query<BeadsQuery>,
) -> ApiResult {
    authenticate(&state, &headers, false)?;
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    let ws = resolve_beads_workspace(&app, query.workspace.as_deref())?;
    let payload = crate::async_runtime::spawn_blocking(move || -> Result<Value, String> {
        let ws_path = std::path::Path::new(&ws);
        let snapshot = crate::beads::snapshot(ws_path)?;
        let policy = crate::headless::beads_policy_snapshot(&app);
        let convoy = crate::convoy_runner::status(&app, &ws);
        let waves = crate::convoy_runner::dag_waves_for_workspace_with_app(&app, ws_path, None)?;
        Ok(json!({
            "workspace": ws,
            "snapshot": snapshot,
            "policy": policy,
            "convoy": convoy,
            "waves": waves,
        }))
    })
    .await
    .map_err(|e| bad(e.to_string()))?
    .map_err(bad)?;
    Ok(Json(payload))
}

#[derive(Deserialize)]
pub(super) struct BeadsActionBody {
    #[serde(default)]
    workspace: Option<String>,
    action: String,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    priority: Option<u8>,
    #[serde(default)]
    parent_id: Option<String>,
    #[serde(default)]
    labels: Option<Vec<String>>,
    #[serde(default)]
    blocked_by: Option<Vec<String>>,
    #[serde(default)]
    agent: Option<String>,
    #[serde(default)]
    from_agent: Option<String>,
    #[serde(default)]
    to_agent: Option<String>,
    #[serde(default)]
    to_role: Option<String>,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    burn: Option<bool>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    pin_target: Option<bool>,
    #[serde(default)]
    send_mail: Option<bool>,
    #[serde(default)]
    mail_id: Option<String>,
    #[serde(default)]
    assignee: Option<String>,
}

enum ValidatedBeadsAction {
    Create {
        input: crate::beads::CreateBeadInput,
    },
    Claim {
        id: String,
        agent: String,
    },
    Close {
        id: String,
        summary: Option<String>,
        burn: bool,
    },
    Release {
        id: String,
        agent: Option<String>,
    },
    Handoff {
        id: String,
        from_agent: Option<String>,
        to_agent: String,
        to_role: Option<String>,
        note: String,
        reason: String,
        pin_target: bool,
        send_mail: bool,
    },
    Escalate {
        id: String,
        from_agent: Option<String>,
        note: String,
    },
    Assign {
        id: String,
        assignee: Option<String>,
    },
    AckMail {
        mail_id: String,
    },
}

fn parse_beads_action(body: BeadsActionBody) -> Result<ValidatedBeadsAction, ApiError> {
    let action = body.action.trim().to_ascii_lowercase();
    match action.as_str() {
        "create" => {
            let title = require_field(body.title, "Bead title is required.")?;
            if title.chars().count() > 500 {
                return Err(bad("Bead title must be at most 500 characters."));
            }
            let kind = crate::beads::BeadKind::parse(body.kind.as_deref().unwrap_or("task"))
                .map_err(bad)?;
            let priority = body.priority.unwrap_or(2).min(4);
            let description = body
                .description
                .or(body.note)
                .unwrap_or_default()
                .trim()
                .to_owned();
            Ok(ValidatedBeadsAction::Create {
                input: crate::beads::CreateBeadInput {
                    title,
                    description,
                    kind,
                    priority,
                    parent_id: clean_opt(body.parent_id),
                    labels: body.labels.unwrap_or_default(),
                    blocked_by: body.blocked_by.unwrap_or_default(),
                },
            })
        }
        "claim" => {
            let id = require_field(body.id, "Bead id is required.")?;
            let agent = clean_opt(body.agent)
                .or_else(|| clean_opt(body.assignee))
                .or_else(|| clean_opt(body.to_agent))
                .or_else(|| clean_opt(body.from_agent))
                .unwrap_or_else(|| "user".into());
            Ok(ValidatedBeadsAction::Claim { id, agent })
        }
        "close" => {
            let id = require_field(body.id, "Bead id is required.")?;
            let summary = clean_opt(body.summary).or_else(|| clean_opt(body.note));
            Ok(ValidatedBeadsAction::Close {
                id,
                summary,
                burn: body.burn.unwrap_or(false),
            })
        }
        "release" => {
            let id = require_field(body.id, "Bead id is required.")?;
            let agent = clean_opt(body.agent).or_else(|| clean_opt(body.from_agent));
            Ok(ValidatedBeadsAction::Release { id, agent })
        }
        "handoff" => {
            let id = require_field(body.id, "Bead id is required.")?;
            let to_agent = clean_opt(body.to_agent)
                .or_else(|| clean_opt(body.assignee))
                .ok_or_else(|| bad("Target agent (to_agent) is required for handoff."))?;
            let from_agent = clean_opt(body.from_agent).or_else(|| clean_opt(body.agent));
            let to_role = clean_opt(body.to_role);
            let note = body.note.unwrap_or_default().trim().to_owned();
            let reason = clean_opt(body.reason).unwrap_or_else(|| "manual_handoff".into());
            Ok(ValidatedBeadsAction::Handoff {
                id,
                from_agent,
                to_agent,
                to_role,
                note,
                reason,
                pin_target: body.pin_target.unwrap_or(false),
                send_mail: body.send_mail.unwrap_or(true),
            })
        }
        "escalate" => {
            let id = require_field(body.id, "Bead id is required.")?;
            let from_agent = clean_opt(body.from_agent).or_else(|| clean_opt(body.agent));
            let note = body.note.unwrap_or_default().trim().to_owned();
            Ok(ValidatedBeadsAction::Escalate {
                id,
                from_agent,
                note,
            })
        }
        "assign" => {
            let id = require_field(body.id, "Bead id is required.")?;
            let assignee = clean_opt(body.assignee).or_else(|| clean_opt(body.to_agent));
            Ok(ValidatedBeadsAction::Assign { id, assignee })
        }
        "ack_mail" => {
            let mail_id = clean_opt(body.mail_id)
                .or_else(|| clean_opt(body.id))
                .ok_or_else(|| bad("Mail id (mail_id) is required."))?;
            Ok(ValidatedBeadsAction::AckMail { mail_id })
        }
        other => Err(bad(format!("Unknown beads action `{other}`."))),
    }
}

fn execute_beads_action(
    app: Option<&crate::AppHandle>,
    workspace: &str,
    action: ValidatedBeadsAction,
) -> Result<Value, String> {
    let ws_path = std::path::Path::new(workspace);
    match action {
        ValidatedBeadsAction::Create { input } => {
            let bead = crate::beads::create_bead(ws_path, input)?;
            serde_json::to_value(bead).map_err(|e| e.to_string())
        }
        ValidatedBeadsAction::Claim { id, agent } => {
            let bead = crate::beads::claim_bead(ws_path, &id, &agent)?;
            serde_json::to_value(bead).map_err(|e| e.to_string())
        }
        ValidatedBeadsAction::Close { id, summary, burn } => {
            crate::beads::close_bead(ws_path, &id, summary.as_deref(), burn)
        }
        ValidatedBeadsAction::Release { id, agent } => {
            let bead = crate::beads::release_bead(ws_path, &id)?;
            if let Some(clean_agent) = agent.as_deref() {
                let _ = crate::beads::clear_hook(ws_path, clean_agent);
            }
            serde_json::to_value(bead).map_err(|e| e.to_string())
        }
        ValidatedBeadsAction::Handoff {
            id,
            from_agent,
            to_agent,
            to_role,
            note,
            reason,
            pin_target,
            send_mail,
        } => {
            let bead = crate::beads::handoff_bead(
                ws_path,
                &id,
                from_agent.as_deref(),
                &to_agent,
                to_role.as_deref(),
                &note,
                &reason,
                pin_target,
                send_mail,
            )?;
            serde_json::to_value(bead).map_err(|e| e.to_string())
        }
        ValidatedBeadsAction::Escalate {
            id,
            from_agent,
            note,
        } => {
            let app = app.ok_or_else(|| "Desktop unavailable.".to_owned())?;
            crate::headless::beads_escalate(app, workspace, &id, from_agent.as_deref(), &note)
        }
        ValidatedBeadsAction::Assign { id, assignee } => {
            let bead = crate::beads::assign_bead(ws_path, &id, assignee.as_deref())?;
            serde_json::to_value(bead).map_err(|e| e.to_string())
        }
        ValidatedBeadsAction::AckMail { mail_id } => {
            let acked = crate::beads::ack_mail(ws_path, &mail_id)?;
            Ok(json!({ "id": mail_id, "acked": acked }))
        }
    }
}

pub(super) async fn beads_action(
    State(state): State<WebState>,
    headers: HeaderMap,
    Json(mut body): Json<BeadsActionBody>,
) -> ApiResult {
    authenticate(&state, &headers, true)?;
    let requested_ws = body.workspace.take();
    let validated = parse_beads_action(body)?;
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    let ws = resolve_beads_workspace(&app, requested_ws.as_deref())?;
    let core = state.core.clone();
    let result = crate::async_runtime::spawn_blocking(move || -> Result<Value, String> {
        let val = execute_beads_action(Some(&app), &ws, validated)?;
        crate::convoy_runner::emit_beads_changed(&app, &ws);
        core.notify();
        Ok(val)
    })
    .await
    .map_err(|e| bad(e.to_string()))?
    .map_err(bad)?;
    Ok(Json(json!({ "ok": true, "result": result })))
}

#[derive(Deserialize)]
pub(super) struct BeadsConvoyBody {
    #[serde(default)]
    workspace: Option<String>,
    action: String,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    convoy_id: Option<String>,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    max_parallel: Option<usize>,
    #[serde(default)]
    isolate_worktrees: Option<bool>,
    #[serde(default)]
    auto_close: Option<bool>,
}

enum ValidatedConvoyAction {
    Start {
        convoy_id: Option<String>,
        provider: String,
        max_parallel: usize,
        isolate_worktrees: bool,
        auto_close: bool,
    },
    Pause,
    Resume,
    Stop,
    Enqueue {
        message: String,
        convoy_id: Option<String>,
        provider: String,
        max_parallel: usize,
        isolate_worktrees: bool,
        auto_close: bool,
    },
}

fn parse_convoy_action(body: BeadsConvoyBody) -> Result<ValidatedConvoyAction, ApiError> {
    let action = body.action.trim().to_ascii_lowercase();
    match action.as_str() {
        "start" => Ok(ValidatedConvoyAction::Start {
            convoy_id: clean_opt(body.convoy_id),
            provider: body.provider.unwrap_or_default(),
            max_parallel: body.max_parallel.unwrap_or(2),
            isolate_worktrees: body.isolate_worktrees.unwrap_or(true),
            auto_close: body.auto_close.unwrap_or(true),
        }),
        "pause" => Ok(ValidatedConvoyAction::Pause),
        "resume" => Ok(ValidatedConvoyAction::Resume),
        "stop" => Ok(ValidatedConvoyAction::Stop),
        "enqueue" => {
            let message = require_field(body.message, "Dispatch message is required.")?;
            if message.chars().count() > 8_000 {
                return Err(bad("Send between 1 and 8,000 characters."));
            }
            Ok(ValidatedConvoyAction::Enqueue {
                message,
                convoy_id: clean_opt(body.convoy_id),
                provider: body.provider.unwrap_or_default(),
                max_parallel: body.max_parallel.unwrap_or(2),
                isolate_worktrees: body.isolate_worktrees.unwrap_or(true),
                auto_close: body.auto_close.unwrap_or(true),
            })
        }
        other => Err(bad(format!("Unknown convoy action `{other}`."))),
    }
}

pub(super) async fn beads_convoy(
    State(state): State<WebState>,
    headers: HeaderMap,
    Json(mut body): Json<BeadsConvoyBody>,
) -> ApiResult {
    authenticate(&state, &headers, true)?;
    let requested_ws = body.workspace.take();
    let validated = parse_convoy_action(body)?;
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    let ws = resolve_beads_workspace(&app, requested_ws.as_deref())?;
    let core = state.core.clone();
    let payload = crate::async_runtime::spawn_blocking(move || -> Result<Value, String> {
        let out = match validated {
            ValidatedConvoyAction::Start {
                convoy_id,
                provider,
                max_parallel,
                isolate_worktrees,
                auto_close,
            } => {
                let req = crate::convoy_runner::ConvoyStartRequest {
                    workspace: ws.clone(),
                    convoy_id,
                    provider,
                    options: crate::provider_models::RunOptions::default(),
                    max_parallel,
                    isolate_worktrees,
                    auto_close,
                    triad_routing: None,
                };
                let view = crate::convoy_runner::start(&app, req)?;
                json!({ "ok": true, "convoy": view })
            }
            ValidatedConvoyAction::Pause => {
                let view = crate::convoy_runner::pause(&app, &ws)?;
                json!({ "ok": true, "convoy": view })
            }
            ValidatedConvoyAction::Resume => {
                let view = crate::convoy_runner::resume(&app, &ws)?;
                json!({ "ok": true, "convoy": view })
            }
            ValidatedConvoyAction::Stop => {
                let view = crate::convoy_runner::stop(&app, &ws)?;
                json!({ "ok": true, "convoy": view })
            }
            ValidatedConvoyAction::Enqueue {
                message,
                convoy_id,
                provider,
                max_parallel,
                isolate_worktrees,
                auto_close,
            } => {
                let req = crate::convoy_runner::ConvoyStartRequest {
                    workspace: ws.clone(),
                    convoy_id,
                    provider,
                    options: crate::provider_models::RunOptions::default(),
                    max_parallel,
                    isolate_worktrees,
                    auto_close,
                    triad_routing: None,
                };
                let warning = crate::headless::beads_convoy_enqueue(&app, req, &message)?;
                let convoy = crate::convoy_runner::status(&app, &ws);
                json!({ "ok": true, "convoy": convoy, "warning": warning })
            }
        };
        core.notify();
        Ok(out)
    })
    .await
    .map_err(|e| bad(e.to_string()))?
    .map_err(bad)?;
    Ok(Json(payload))
}

pub(super) async fn queue(
    State(state): State<WebState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(request): Json<crate::message_queue::Request>,
) -> ApiResult {
    authenticate(
        &state,
        &headers,
        !matches!(request, crate::message_queue::Request::Load {}),
    )?;
    if let crate::message_queue::Request::Edit { prompt, .. } = &request {
        if prompt.trim().is_empty() || prompt.chars().count() > 16_000 {
            return Err(bad("Enter a message of up to 16,000 characters."));
        }
    }
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    session_workspace(&app, &id)?;
    let result =
        crate::async_runtime::spawn_blocking(move || runner::queue_request(&app, &id, request))
            .await
            .map_err(|e| bad(e.to_string()))?
            .map_err(|e| ApiError(StatusCode::CONFLICT, e))?;
    Ok(Json(json!(result)))
}

#[derive(Default, Deserialize)]
pub(super) struct ModelQuery {
    #[serde(default)]
    refresh: bool,
}
pub(super) async fn models(
    State(state): State<WebState>,
    headers: HeaderMap,
    Path(provider): Path<crate::providers::Provider>,
    Query(query): Query<ModelQuery>,
) -> ApiResult {
    authenticate(&state, &headers, false)?;
    let catalog = crate::async_runtime::spawn_blocking(move || {
        crate::provider_models::catalog(provider, query.refresh)
    })
    .await
    .map_err(|e| bad(e.to_string()))?;
    Ok(Json(json!(catalog)))
}
pub(super) async fn configure(
    State(state): State<WebState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(options): Json<crate::provider_models::RunOptions>,
) -> ApiResult {
    authenticate(&state, &headers, true)?;
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    runner::configure_session(
        &app,
        &app.state::<runner::AgentState>(),
        &id,
        options,
        false,
    )
    .map_err(|e| ApiError(StatusCode::CONFLICT, e))?;
    Ok(Json(json!({"ok":true})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PermissionsRequest {
    yolo: bool,
}
pub(super) async fn set_permissions(
    State(state): State<WebState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<PermissionsRequest>,
) -> ApiResult {
    authenticate(&state, &headers, true)?;
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    let result = runner::agent_set_permissions(
        app.clone(),
        app.state::<runner::AgentState>(),
        id,
        body.yolo,
    )
    .map_err(|e| ApiError(StatusCode::CONFLICT, e))?;
    Ok(Json(result))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AttachRequest {
    name: String,
    data_base64: String,
}
pub(super) async fn attach(
    State(state): State<WebState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<AttachRequest>,
) -> ApiResult {
    authenticate(&state, &headers, true)?;
    if body.name.trim().is_empty() || body.name.len() > 200 {
        return Err(bad("Choose a valid image filename."));
    }
    let valid_prefix = body.data_base64.starts_with("data:image/png;base64,")
        || body.data_base64.starts_with("data:image/jpeg;base64,")
        || body.data_base64.starts_with("data:image/webp;base64,")
        || body.data_base64.starts_with("data:image/gif;base64,");
    if !valid_prefix {
        return Err(bad("Only PNG, JPEG, WebP, or GIF images can be attached."));
    }
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    let workspace = session_workspace(&app, &id)?;
    let name = body.name;
    let data_base64 = body.data_base64;
    let info = crate::async_runtime::spawn_blocking(move || {
        runner::agent_save_attachment(Some(workspace), name, data_base64)
    })
    .await
    .map_err(|e| bad(e.to_string()))?
    .map_err(bad)?;
    Ok(Json(json!(info)))
}

pub(super) async fn git_context(
    State(state): State<WebState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    authenticate(&state, &headers, false)?;
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    let workspace = session_workspace(&app, &id)?;
    let git = crate::app_context::git_state(workspace.clone())
        .await
        .map_err(bad)?;
    let root = git.get("root").and_then(|v| v.as_str()).unwrap_or("");
    let current = git.get("current").and_then(|v| v.as_str()).unwrap_or("");
    let status = git.get("status").and_then(|v| v.as_str()).unwrap_or("");
    if root.is_empty() && current.is_empty() && status.is_empty() {
        return Err(bad("No Git repository in this project."));
    }
    let branch = if current.is_empty() { "HEAD" } else { current };
    let diff = crate::app_context::git_file_diff(workspace, branch.to_string(), String::new())
        .await
        .ok()
        .and_then(|v| v.get("diff").and_then(|d| d.as_str()).map(str::to_owned))
        .unwrap_or_default();
    Ok(Json(json!({
        "root": root,
        "current": branch,
        "status": status,
        "diff": diff,
    })))
}

pub(super) async fn diagnostics(
    State(state): State<WebState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    authenticate(&state, &headers, false)?;
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    let workspace = session_workspace(&app, &id)?;
    let report = crate::async_runtime::spawn_blocking(move || {
        crate::app_context::diagnostics(&app, &workspace, Some(&id))
    })
    .await
    .map_err(|e| bad(e.to_string()))?;
    Ok(Json(report))
}

pub(super) fn session_workspace(app: &crate::AppHandle, id: &str) -> Result<String, ApiError> {
    app.state::<SessionLog>()
        .summaries()
        .into_iter()
        .find(|s| s.id == id)
        .map(|s| s.workspace)
        .ok_or(ApiError(
            StatusCode::NOT_FOUND,
            "This conversation is closed.".into(),
        ))
}
pub(super) async fn bots_request(
    State(state): State<WebState>,
    headers: HeaderMap,
    Json(request): Json<crate::bots::Request>,
) -> ApiResult {
    authenticate(
        &state,
        &headers,
        !matches!(&request, crate::bots::Request::List {}),
    )?;
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    let view = crate::bots::bots_request(app, request)
        .await
        .map_err(|e| ApiError(StatusCode::CONFLICT, e))?;
    Ok(Json(json!(view)))
}
pub(super) async fn bot_memory(
    State(state): State<WebState>,
    headers: HeaderMap,
    Path((id, bot)): Path<(String, String)>,
    Json(request): Json<crate::memory::Request>,
) -> ApiResult {
    authenticate(
        &state,
        &headers,
        !matches!(&request, crate::memory::Request::List { .. }),
    )?;
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    let workspace = session_workspace(&app, &id)?;
    let view = crate::bots::bots_memory(app, bot, workspace, request)
        .await
        .map_err(|e| ApiError(StatusCode::CONFLICT, e))?;
    Ok(Json(json!(view)))
}
pub(super) async fn bot_chat(
    State(state): State<WebState>,
    headers: HeaderMap,
    Path((id, bot)): Path<(String, String)>,
) -> ApiResult {
    authenticate(&state, &headers, true)?;
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    let workspace = session_workspace(&app, &id)?;
    let profile = app.state::<crate::bots::Store>().get(&bot).map_err(bad)?;
    if !profile.enabled {
        return Err(bad("This bot is disabled."));
    }
    let sessions = app.state::<SessionLog>().summaries();
    if let Some(existing) = sessions.iter().find(|s| {
        s.bot.as_ref().is_some_and(|b| b.id == bot)
            && s.workspace == workspace
            && !s.id.starts_with("bot-run-")
    }) {
        return Ok(Json(json!({"id":existing.id})));
    }
    if sessions.len() >= 32 {
        return Err(bad(
            "Close a desktop conversation before opening another bot.",
        ));
    }
    let tab = uuid::Uuid::new_v4().to_string();
    app.emit(
        "bot-chat-open",
        json!({"tab_id":tab,"bot":profile,"workspace":workspace}),
    )
    .map_err(|e| bad(e.to_string()))?;
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if let Some(session) = app
            .state::<SessionLog>()
            .summaries()
            .into_iter()
            .find(|s| s.id.starts_with(&format!("{tab}-agent-")))
        {
            return Ok(Json(json!({"id":session.id})));
        }
    }
    Err(bad("The desktop has not opened the bot conversation yet. Check Velum on your desktop before trying again."))
}
pub(super) async fn automation_request(
    State(state): State<WebState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(request): Json<crate::automation::Request>,
) -> ApiResult {
    authenticate(
        &state,
        &headers,
        !matches!(
            &request,
            crate::automation::Request::List {} | crate::automation::Request::Preview { .. }
        ),
    )?;
    // The global scheduler toggle affects every workspace, so it stays a
    // desktop-only action; remote clients may act on their own jobs below.
    if matches!(request, crate::automation::Request::Configure { .. }) {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "The automation scheduler can only be toggled on the desktop.".into(),
        ));
    }
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    let workspace = session_workspace(&app, &id)?;
    let workspace_key = crate::automation::canonical(&workspace).map_err(bad)?;
    if let crate::automation::Request::Run { id }
    | crate::automation::Request::Pause { id, .. }
    | crate::automation::Request::SetAutomatic { id, .. }
    | crate::automation::Request::Stop { id } = &request
    {
        let view = app.state::<crate::automation::Store>().view();
        if !view
            .snapshot
            .jobs
            .iter()
            .any(|j| &j.id == id && j.workspace == workspace_key)
        {
            return Err(ApiError(
                StatusCode::FORBIDDEN,
                "This job belongs to another workspace.".into(),
            ));
        }
    }
    let mut value = crate::automation::automation_request(app, request)
        .await
        .map_err(|e| ApiError(StatusCode::CONFLICT, e))?;
    filter_automation_workspace(&mut value, &workspace_key);
    Ok(Json(value))
}
pub(super) fn filter_automation_workspace(value: &mut Value, workspace: &str) {
    if let Some(jobs) = value.get_mut("jobs").and_then(|v| v.as_array_mut()) {
        jobs.retain(|j| j["workspace"].as_str() == Some(workspace));
        let ids = jobs
            .iter()
            .filter_map(|j| j["id"].as_str().map(str::to_owned))
            .collect::<Vec<_>>();
        if let Some(runs) = value.get_mut("runs").and_then(|v| v.as_array_mut()) {
            runs.retain(|r| {
                r["workspace"].as_str() == Some(workspace)
                    || r["workspace"].as_str().unwrap_or("").is_empty()
                        && r["job_id"]
                            .as_str()
                            .is_some_and(|id| ids.iter().any(|v| v == id))
            });
        }
    }
}
pub(super) async fn kanban_request(
    State(state): State<WebState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(request): Json<crate::kanban::Request>,
) -> ApiResult {
    authenticate(
        &state,
        &headers,
        !matches!(request, crate::kanban::Request::Load {}),
    )?;
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    let workspace = app
        .state::<SessionLog>()
        .summaries()
        .into_iter()
        .find(|s| s.id == id)
        .ok_or(ApiError(
            StatusCode::NOT_FOUND,
            "This conversation is closed.".into(),
        ))?
        .workspace;
    let result = crate::kanban::kanban_request(app, workspace, request)
        .await
        .map_err(|e| ApiError(StatusCode::CONFLICT, e))?;
    Ok(Json(json!(result)))
}

pub(super) async fn memory_request(
    State(state): State<WebState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(request): Json<crate::memory::Request>,
) -> ApiResult {
    let writing = !matches!(request, crate::memory::Request::List { .. });
    authenticate(&state, &headers, writing)?;
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    let workspace = app
        .state::<SessionLog>()
        .summaries()
        .into_iter()
        .find(|s| s.id == id)
        .ok_or(ApiError(
            StatusCode::NOT_FOUND,
            "This conversation is closed.".into(),
        ))?
        .workspace;
    let result = app
        .state::<crate::memory::Store>()
        .request(&workspace, request)
        .map_err(|e| ApiError(StatusCode::CONFLICT, e))?;
    if writing {
        crate::memory::changed(&app);
    }
    Ok(Json(json!(result)))
}

pub(super) async fn stop(
    State(state): State<WebState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    authenticate(&state, &headers, true)?;
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    crate::async_runtime::spawn_blocking(move || {
        runner::agent_stop(app.clone(), app.state::<runner::AgentState>(), id)
    })
    .await
    .map_err(|e| bad(e.to_string()))?
    .map_err(bad)?;
    Ok(Json(json!({"ok":true})))
}

pub(super) async fn close_session(
    State(state): State<WebState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    authenticate(&state, &headers, true)?;
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    let tab_id = id
        .split_once("-agent-")
        .map(|(tab, _)| tab)
        .unwrap_or(&id)
        .to_owned();
    app.emit("remote-chat-close", json!({"tab_id": tab_id}))
        .map_err(|e| bad(e.to_string()))?;
    for _ in 0..30 {
        tokio::time::sleep(Duration::from_millis(80)).await;
        if !app
            .state::<SessionLog>()
            .summaries()
            .iter()
            .any(|s| s.id == id)
        {
            break;
        }
    }
    Ok(Json(json!({"ok": true})))
}

pub(super) async fn providers_auth(State(state): State<WebState>, headers: HeaderMap) -> ApiResult {
    authenticate(&state, &headers, false)?;
    Ok(Json(crate::provider_auth::providers_auth_overview().await))
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum ProviderAuthAction {
    ClaudeStart {
        id: String,
        #[serde(default)]
        mode: Option<String>,
    },
    ClaudeStatus {
        id: String,
    },
    ClaudeCancel {
        id: String,
    },
    ClaudeLogout {},
    AntigravityStart {
        id: String,
    },
    AntigravityStatus {
        id: String,
    },
    AntigravitySubmit {
        id: String,
        code: String,
    },
    AntigravityCancel {
        id: String,
    },
}

pub(super) async fn providers_auth_action(
    State(state): State<WebState>,
    headers: HeaderMap,
    Json(action): Json<ProviderAuthAction>,
) -> ApiResult {
    authenticate(&state, &headers, true)?;
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    match action {
        ProviderAuthAction::ClaudeStart { id, mode } => {
            crate::provider_auth::claude_login_start(
                app.clone(),
                app.state::<crate::provider_auth::AuthState>(),
                id,
                mode,
            )
            .map_err(bad)?;
            Ok(Json(json!({"ok": true})))
        }
        ProviderAuthAction::ClaudeStatus { id } => {
            let snap = crate::provider_auth::claude_login_status(
                app.state::<crate::provider_auth::AuthState>(),
                id,
            )
            .map_err(bad)?;
            Ok(Json(json!(snap)))
        }
        ProviderAuthAction::ClaudeCancel { id } => {
            crate::provider_auth::claude_login_cancel(
                app.state::<crate::provider_auth::AuthState>(),
                id,
            );
            Ok(Json(json!({"ok": true})))
        }
        ProviderAuthAction::ClaudeLogout {} => {
            let status = crate::provider_auth::claude_auth_logout()
                .await
                .map_err(bad)?;
            Ok(Json(json!(status)))
        }
        ProviderAuthAction::AntigravityStart { id } => {
            crate::provider_auth::antigravity_login_start(
                app.clone(),
                app.state::<crate::provider_auth::AuthState>(),
                id,
            )
            .map_err(bad)?;
            Ok(Json(json!({"ok": true})))
        }
        ProviderAuthAction::AntigravityStatus { id } => {
            let snap = crate::provider_auth::antigravity_login_status(
                app.state::<crate::provider_auth::AuthState>(),
                id,
            )
            .map_err(bad)?;
            Ok(Json(json!(snap)))
        }
        ProviderAuthAction::AntigravitySubmit { id, code } => {
            crate::provider_auth::antigravity_login_submit(
                app.state::<crate::provider_auth::AuthState>(),
                id,
                code,
            )
            .map_err(bad)?;
            Ok(Json(json!({"ok": true})))
        }
        ProviderAuthAction::AntigravityCancel { id } => {
            crate::provider_auth::antigravity_login_cancel(
                app.state::<crate::provider_auth::AuthState>(),
                id,
            );
            Ok(Json(json!({"ok": true})))
        }
    }
}

pub(super) async fn git_workstation_state(
    State(state): State<WebState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    authenticate(&state, &headers, false)?;
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    let workspace = session_workspace(&app, &id)?;
    let git = crate::app_context::git_state(workspace)
        .await
        .map_err(bad)?;
    Ok(Json(git))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct GitDiffQuery {
    #[serde(default)]
    base: Option<String>,
    #[serde(default)]
    path: Option<String>,
}

pub(super) async fn git_workstation_diff(
    State(state): State<WebState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<GitDiffQuery>,
) -> ApiResult {
    authenticate(&state, &headers, false)?;
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    let workspace = session_workspace(&app, &id)?;
    let base = body.base.unwrap_or_default();
    let path = body.path.unwrap_or_default();
    let diff = crate::app_context::git_file_diff(workspace, base, path)
        .await
        .map_err(bad)?;
    Ok(Json(diff))
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum GitWorkstationAction {
    Stage {
        path: Option<String>,
    },
    Unstage {
        path: Option<String>,
    },
    StageAll {},
    UnstageAll {},
    Discard {
        path: String,
    },
    Commit {
        message: String,
    },
    Checkout {
        branch: String,
        #[serde(default)]
        create: bool,
    },
    Pull {},
    Push {},
}

pub(super) async fn git_workstation_action(
    State(state): State<WebState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(action): Json<GitWorkstationAction>,
) -> ApiResult {
    authenticate(&state, &headers, true)?;
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    let workspace = session_workspace(&app, &id)?;
    let ws_clone = workspace.clone();
    let output = crate::async_runtime::spawn_blocking(move || {
        let root = std::path::Path::new(&ws_clone);
        match action {
            GitWorkstationAction::Stage { path } => {
                crate::workspace_tools::git_stage(root, path.as_deref())
            }
            GitWorkstationAction::Unstage { path } => {
                crate::workspace_tools::git_unstage(root, path.as_deref())
            }
            GitWorkstationAction::StageAll {} => crate::workspace_tools::git_stage(root, None),
            GitWorkstationAction::UnstageAll {} => crate::workspace_tools::git_unstage(root, None),
            GitWorkstationAction::Discard { path } => {
                crate::workspace_tools::git_discard(root, &path)
            }
            GitWorkstationAction::Commit { message } => {
                crate::workspace_tools::git_commit(root, &message)
            }
            GitWorkstationAction::Checkout { branch, create } => {
                crate::workspace_tools::git_checkout(root, &branch, create)
            }
            GitWorkstationAction::Pull {} => crate::workspace_tools::git_pull(root),
            GitWorkstationAction::Push {} => crate::workspace_tools::git_push(root),
        }
    })
    .await
    .map_err(|e| bad(e.to_string()))?
    .map_err(bad)?;
    let refreshed = crate::app_context::git_state(workspace)
        .await
        .map_err(bad)?;
    Ok(Json(
        json!({"ok": true, "output": output, "state": refreshed}),
    ))
}

#[derive(Default, Deserialize)]
pub(super) struct TerminalPollQuery {
    #[serde(default)]
    after: u64,
}

pub(super) async fn terminal_poll(
    State(state): State<WebState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<TerminalPollQuery>,
) -> ApiResult {
    authenticate(&state, &headers, false)?;
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    let snap = app
        .state::<crate::pty::PtyState>()
        .remote_snapshot(&id, query.after);
    Ok(Json(json!(snap)))
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum TerminalAction {
    Open {
        #[serde(default)]
        mode: Option<String>,
        #[serde(default)]
        cols: Option<u16>,
        #[serde(default)]
        rows: Option<u16>,
    },
    Write {
        data: String,
    },
    Resize {
        cols: u16,
        rows: u16,
    },
    Close {},
}

pub(super) async fn terminal_action(
    State(state): State<WebState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(action): Json<TerminalAction>,
) -> ApiResult {
    authenticate(&state, &headers, true)?;
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    let pty = app.state::<crate::pty::PtyState>();
    match action {
        TerminalAction::Open { mode, cols, rows } => {
            let summary = app
                .state::<SessionLog>()
                .summaries()
                .into_iter()
                .find(|s| s.id == id)
                .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "Conversation not found.".into()))?;
            let mode = mode.unwrap_or_else(|| "shell".into());
            let snap = pty
                .remote_open(
                    &id,
                    std::path::Path::new(&summary.workspace),
                    Some(summary.provider),
                    &mode,
                    cols.unwrap_or(92),
                    rows.unwrap_or(28),
                )
                .map_err(bad)?;
            Ok(Json(json!(snap)))
        }
        TerminalAction::Write { data } => {
            pty.remote_write(&id, &data).map_err(bad)?;
            Ok(Json(json!({"ok": true})))
        }
        TerminalAction::Resize { cols, rows } => {
            pty.remote_resize(&id, cols, rows).map_err(bad)?;
            Ok(Json(json!({"ok": true})))
        }
        TerminalAction::Close {} => {
            pty.remote_close(&id);
            Ok(Json(json!({"ok": true})))
        }
    }
}

pub(super) async fn session_skills_get(
    State(state): State<WebState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    authenticate(&state, &headers, false)?;
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    let installed = crate::skills::skills_list(app.state::<crate::skills::SkillState>());
    let selected = crate::runner::session_skill_ids(&app.state::<crate::runner::AgentState>(), &id);
    Ok(Json(json!({
        "installed": installed,
        "selected": selected,
    })))
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum SessionSkillsAction {
    Select { skill_ids: Vec<String> },
    Enable { id: String, enabled: bool },
}

pub(super) async fn session_skills_action(
    State(state): State<WebState>,
    headers: HeaderMap,
    Path(session_id): Path<String>,
    Json(action): Json<SessionSkillsAction>,
) -> ApiResult {
    authenticate(&state, &headers, true)?;
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    match action {
        SessionSkillsAction::Select { skill_ids } => {
            let saved = crate::runner::agent_configure_skills(
                app.clone(),
                app.state::<crate::runner::AgentState>(),
                session_id,
                skill_ids,
            )
            .map_err(bad)?;
            Ok(Json(json!({"ok": true, "selected": saved})))
        }
        SessionSkillsAction::Enable { id, enabled } => {
            crate::skills::skills_enable(app.state::<crate::skills::SkillState>(), id, enabled)
                .map_err(bad)?;
            let installed = crate::skills::skills_list(app.state::<crate::skills::SkillState>());
            Ok(Json(json!({"ok": true, "installed": installed})))
        }
    }
}

pub(super) async fn swarm_enable(State(state): State<WebState>, headers: HeaderMap) -> ApiResult {
    authenticate(&state, &headers, true)?;
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    let current = crate::tool_bridge::agent_tools_status(app.clone());
    let mut perms: crate::tool_bridge::Permissions =
        serde_json::from_value(current["permissions"].clone())
            .map_err(|_| bad("Unable to read host tool permissions."))?;
    if !perms.enabled {
        return Err(bad(
            "Host agent tools are disabled on desktop. Enable them in Desktop Settings → Tools first.",
        ));
    }
    if !perms.swarm {
        perms.swarm = true;
        let updated = crate::tool_bridge::agent_tools_configure(app, perms).map_err(bad)?;
        return Ok(Json(updated));
    }
    Ok(Json(current))
}

pub(super) async fn updates_get(State(state): State<WebState>, headers: HeaderMap) -> ApiResult {
    authenticate(&state, &headers, false)?;
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    let status = crate::updates::updates_status(app.state::<crate::updates::UpdateState>());
    Ok(Json(json!(status)))
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum UpdatesAction {
    Check {},
    Download {},
    Install {},
}

pub(super) async fn updates_action(
    State(state): State<WebState>,
    headers: HeaderMap,
    Json(action): Json<UpdatesAction>,
) -> ApiResult {
    authenticate(&state, &headers, true)?;
    let app = state.app.ok_or_else(|| bad("Desktop unavailable."))?;
    match action {
        UpdatesAction::Check {} => {
            let status = crate::updates::updates_check(app).await.map_err(bad)?;
            Ok(Json(json!(status)))
        }
        UpdatesAction::Download {} => {
            let status = crate::updates::updates_download(app).await.map_err(bad)?;
            Ok(Json(json!(status)))
        }
        UpdatesAction::Install {} => {
            crate::updates::updates_install(app).await.map_err(bad)?;
            Ok(Json(json!({"ok": true, "restarting": true})))
        }
    }
}

pub(super) async fn events(
    State(state): State<WebState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    authenticate(&state, &headers, false)?;
    let mut receiver = state.core.changes.subscribe();
    let stream = async_stream::stream! {
        yield Ok::<Event, Infallible>(Event::default().event("change").data("ready"));
        let mut check = tokio::time::interval(Duration::from_secs(2));
        loop {
            let changed = tokio::select! { result = receiver.changed() => { if result.is_err() { break; } true }, _ = check.tick() => false };
            if authenticate(&state, &headers, false).is_err() {
                yield Ok(Event::default().event("revoked").data("Pair again"));
                break;
            }
            if changed { yield Ok(Event::default().event("change").data("updated")); }
        }
    };
    Ok(Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
        .into_response())
}

pub(super) async fn asset(uri: axum::http::Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let name = if path.is_empty() { "remote.html" } else { path };
    let allowed = matches!(
        name,
        "remote.html"
            | "manifest.webmanifest"
            | "sw.js"
            | "velum-icon.png"
            | "velum-192.png"
            | "velum-512.png"
    ) || name.strip_prefix("assets/").is_some_and(|s| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    });
    if !allowed {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some((bytes, mime_type)) = super::bundled_asset(name) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut response = Response::new(Body::from(bytes));
    if let Ok(mime) = HeaderValue::from_str(mime_type) {
        response.headers_mut().insert("content-type", mime);
    }
    response
}

#[cfg(test)]
mod beads_tests {
    use super::*;
    use axum::http::Request;
    use tower::ServiceExt;

    fn test_state(control: bool, transport: Transport) -> (WebState, String) {
        let token = remote_auth::secret();
        let saved = Saved {
            enabled: transport == Transport::Tailscale,
            lan_enabled: transport == Transport::Lan,
            tunnel_enabled: false,
            devices: vec![Device {
                id: "phone".into(),
                name: "Test phone".into(),
                control,
                usb: transport == Transport::Usb,
                lan: transport == Transport::Lan,
                tunnel: transport == Transport::Tunnel,
                tailscale: transport == Transport::Tailscale,
                credential_hash: remote_auth::hash(&token),
                created_at: remote_auth::now(),
                expires_at: remote_auth::now() + 60,
            }],
        };
        let (changes, _) = watch::channel(0);
        let (stop, _stopped) = oneshot::channel();
        let lan = (transport == Transport::Lan).then(|| LanLink {
            ip: std::net::Ipv4Addr::new(10, 0, 0, 160),
            origin: "http://10.0.0.160:43828".into(),
            _stop: stop,
        });
        let test_id = uuid::Uuid::new_v4();
        let path = std::env::temp_dir().join(format!("beads-remote-{test_id}.json"));
        let core = Arc::new(Core {
            inner: Mutex::new(Inner {
                auth: Auth::new(saved),
                origin: (transport == Transport::Tailscale)
                    .then(|| "https://desktop.test.ts.net:8443".into()),
                server: None,
                serve: None,
                tailscale: tailscale::Status::default(),
                error: None,
                usb: None,
                usb_paused: false,
                lan,
                lan_status: lan::Status::default(),
                lan_error: None,
                tunnel: None,
                tunnel_status: tunnel::Status::default(),
                tunnel_error: None,
                pushed_tunnel: None,
                pushed_usb: None,
            }),
            changes,
            operation: tokio::sync::Mutex::new(()),
            path,
        });
        (
            WebState {
                core,
                app: None,
                transport,
            },
            token,
        )
    }

    fn build_request(
        transport: Transport,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> Request<Body> {
        let (host, origin) = match transport {
            Transport::Lan => ("10.0.0.160:43828", "http://10.0.0.160:43828"),
            _ => (
                "desktop.test.ts.net:8443",
                "https://desktop.test.ts.net:8443",
            ),
        };
        let mut req = Request::builder().uri(path).header("host", host);
        if let Some(tok) = token {
            req = req.header("authorization", format!("Bearer {tok}"));
        }
        if let Some(json_body) = body {
            req.method("POST")
                .header("origin", origin)
                .header("x-muse-request", "1")
                .header("content-type", "application/json")
                .body(Body::from(json_body.to_string()))
                .unwrap()
        } else {
            req.body(Body::empty()).unwrap()
        }
    }

    async fn response_json(resp: Response) -> (StatusCode, Value) {
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 64)
            .await
            .unwrap();
        let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, val)
    }

    #[tokio::test]
    async fn beads_endpoints_enforce_authentication_and_control() {
        let (full_state, full_token) = test_state(true, Transport::Tailscale);
        let (view_state, view_token) = test_state(false, Transport::Tailscale);
        let (lan_state, lan_token) = test_state(true, Transport::Lan);

        // Unauthenticated requests must be rejected with 401.
        for (path, body) in [
            ("/api/beads", None),
            (
                "/api/beads/action",
                Some(json!({"action": "create", "title": "t"})),
            ),
            ("/api/beads/convoy", Some(json!({"action": "pause"}))),
        ] {
            let resp = router(full_state.clone())
                .oneshot(build_request(Transport::Tailscale, path, None, body))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "path {path}");
        }

        // View-only device can reach GET /api/beads (past auth)
        // but is forbidden on mutating endpoints.
        let resp = router(view_state.clone())
            .oneshot(build_request(
                Transport::Tailscale,
                "/api/beads",
                Some(&view_token),
                None,
            ))
            .await
            .unwrap();
        let (status, body) = response_json(resp).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"], "Desktop unavailable.");

        for (path, payload) in [
            (
                "/api/beads/action",
                json!({"action": "create", "title": "x"}),
            ),
            ("/api/beads/convoy", json!({"action": "start"})),
        ] {
            let resp = router(view_state.clone())
                .oneshot(build_request(
                    Transport::Tailscale,
                    path,
                    Some(&view_token),
                    Some(payload.clone()),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::FORBIDDEN, "view-only {path}");

            let lan_resp = router(lan_state.clone())
                .oneshot(build_request(
                    Transport::Lan,
                    path,
                    Some(&lan_token),
                    Some(payload),
                ))
                .await
                .unwrap();
            assert_eq!(lan_resp.status(), StatusCode::FORBIDDEN, "lan {path}");
        }

        // Full-control device passes auth on mutating endpoints.
        let resp = router(full_state)
            .oneshot(build_request(
                Transport::Tailscale,
                "/api/beads/convoy",
                Some(&full_token),
                Some(json!({"action": "pause"})),
            ))
            .await
            .unwrap();
        let (status, body) = response_json(resp).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"], "Desktop unavailable.");
    }

    async fn assert_bad_request(
        state: &WebState,
        token: &str,
        path: &str,
        payload: Value,
        expected_substr: &str,
    ) {
        let resp = router(state.clone())
            .oneshot(build_request(
                Transport::Tailscale,
                path,
                Some(token),
                Some(payload.clone()),
            ))
            .await
            .unwrap();
        let (status, body) = response_json(resp).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {payload}");
        let msg = body["error"].as_str().unwrap_or_default();
        assert!(msg.contains(expected_substr), "{msg}");
    }

    #[tokio::test]
    async fn beads_action_and_convoy_validate_payloads() {
        let (state, token) = test_state(true, Transport::Tailscale);

        assert_bad_request(
            &state,
            &token,
            "/api/beads/action",
            json!({"action": "delete_everything"}),
            "Unknown beads action",
        )
        .await;
        assert_bad_request(
            &state,
            &token,
            "/api/beads/action",
            json!({"action": "create", "title": "   "}),
            "Bead title is required",
        )
        .await;
        assert_bad_request(
            &state,
            &token,
            "/api/beads/action",
            json!({"action": "create", "title": "ok", "kind": "banana"}),
            "Unknown bead kind",
        )
        .await;
        assert_bad_request(
            &state,
            &token,
            "/api/beads/action",
            json!({"action": "claim"}),
            "Bead id is required",
        )
        .await;
        assert_bad_request(
            &state,
            &token,
            "/api/beads/action",
            json!({"action": "handoff", "id": "vb-1"}),
            "Target agent (to_agent) is required",
        )
        .await;
        assert_bad_request(
            &state,
            &token,
            "/api/beads/action",
            json!({"action": "ack_mail"}),
            "Mail id (mail_id) is required",
        )
        .await;
        assert_bad_request(
            &state,
            &token,
            "/api/beads/convoy",
            json!({"action": "explode"}),
            "Unknown convoy action",
        )
        .await;
        assert_bad_request(
            &state,
            &token,
            "/api/beads/convoy",
            json!({"action": "enqueue", "message": "   "}),
            "Dispatch message is required",
        )
        .await;
    }

    fn run_action(ws: &str, payload: Value) -> Value {
        let body: BeadsActionBody = serde_json::from_value(payload).unwrap();
        let parsed = parse_beads_action(body).unwrap();
        execute_beads_action(None, ws, parsed).unwrap()
    }

    #[test]
    fn beads_action_execution_supports_full_lifecycle() {
        let run_id = uuid::Uuid::new_v4();
        let ws_dir = std::env::temp_dir().join(format!("velum-beads-exec-{run_id}"));
        std::fs::create_dir_all(&ws_dir).unwrap();
        let ws = ws_dir.to_string_lossy().into_owned();

        // 1. Create
        let created = run_action(
            &ws,
            json!({
                "action": "create",
                "title": "Mobile beads smoke",
                "kind": "feature",
                "priority": 1
            }),
        );
        let bead_id = created["id"].as_str().unwrap().to_owned();
        assert_eq!(created["kind"], "feature");
        assert_eq!(created["priority"], 1);

        // 2. Assign
        let assigned = run_action(
            &ws,
            json!({
                "action": "assign",
                "id": bead_id,
                "assignee": "antigravity"
            }),
        );
        assert_eq!(assigned["assignee"], "antigravity");

        // 3. Claim
        let claimed = run_action(
            &ws,
            json!({
                "action": "claim",
                "id": bead_id,
                "assignee": "antigravity"
            }),
        );
        assert_eq!(claimed["status"], "in_progress");

        // 4. Handoff (defaults send_mail = true)
        let handoff_body: BeadsActionBody = serde_json::from_value(json!({
            "action": "handoff",
            "id": bead_id,
            "from_agent": "antigravity",
            "to_agent": "codex",
            "to_role": "architect",
            "note": "Review security boundary"
        }))
        .unwrap();
        let handoff_action = parse_beads_action(handoff_body).unwrap();
        let ValidatedBeadsAction::Handoff { send_mail, .. } = &handoff_action else {
            panic!("expected handoff action");
        };
        assert!(*send_mail);
        let handed = execute_beads_action(None, &ws, handoff_action).unwrap();
        assert_eq!(handed["assignee"], "codex");

        // 5. Ack generated mail
        let snap = crate::beads::snapshot(&ws_dir).unwrap();
        let mail_id = snap["mail"][0]["id"]
            .as_str()
            .expect("handoff should send mail by default")
            .to_owned();
        let acked = run_action(
            &ws,
            json!({
                "action": "ack_mail",
                "mail_id": mail_id
            }),
        );
        assert_eq!(acked["acked"], true);

        // 6. Release
        let released = run_action(
            &ws,
            json!({
                "action": "release",
                "id": bead_id
            }),
        );
        assert_eq!(released["status"], "open");

        // 7. Close
        let closed = run_action(
            &ws,
            json!({
                "action": "close",
                "id": bead_id,
                "note": "Verified end to end"
            }),
        );
        assert_eq!(closed["status"], "closed");

        let _ = std::fs::remove_dir_all(&ws_dir);
    }
}
