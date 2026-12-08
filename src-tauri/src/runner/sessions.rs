use super::*;

pub(super) fn emit(app: &AppHandle, id: &str, event: AgentEvent) {
    let seq = app
        .state::<crate::session_log::SessionLog>()
        .record(id, &event);
    app.state::<crate::history::HistoryState>().mark(id);
    crate::remote::changed(app);
    // Emit failures mean the window is gone; nothing left to report to.
    let _ = app.emit(
        "agent-event",
        serde_json::json!({ "id": id, "seq": seq, "event": event }),
    );
}

pub(super) fn publish_interactions(
    app: &AppHandle,
    id: &str,
    broker: &crate::interactions::Broker,
) {
    let snapshot = broker.snapshot();
    app.state::<crate::session_log::SessionLog>()
        .interactions_changed(id, broker.waiting());
    let _ = app.emit(
        "agent-interactions",
        serde_json::json!({"id": id, "snapshot": snapshot}),
    );
    crate::remote::changed(app);
}

pub fn interactions_snapshot(
    app: &AppHandle,
    id: &str,
) -> Result<crate::interactions::Snapshot, String> {
    let state = app.state::<AgentState>();
    let session = state
        .sessions
        .lock()
        .map_err(|_| "Agent state unavailable.")?
        .get(id)
        .cloned()
        .ok_or("Conversation is unavailable.")?;
    let broker = session
        .interactions
        .lock()
        .map_err(|_| "Approval state unavailable.")?
        .clone();
    Ok(broker.map(|b| b.snapshot()).unwrap_or_default())
}

pub fn respond_interaction(
    app: &AppHandle,
    id: &str,
    decision: crate::interactions::Decision,
    source: &str,
) -> Result<crate::interactions::Snapshot, String> {
    let state = app.state::<AgentState>();
    // Share the admission lock with Stop/replacement. The adapter checks the
    // turn generation again immediately before writing the provider command.
    let sessions = state
        .sessions
        .lock()
        .map_err(|_| "Agent state unavailable.")?;
    let session = sessions.get(id).ok_or("Conversation is unavailable.")?;
    let broker = session
        .interactions
        .lock()
        .map_err(|_| "Approval state unavailable.")?
        .clone()
        .ok_or("This turn has no interactive requests.")?;
    let snapshot = broker.respond(decision, source)?;
    publish_interactions(app, id, &broker);
    Ok(snapshot)
}

#[tauri::command]
pub fn agent_interactions(
    app: AppHandle,
    id: String,
) -> Result<crate::interactions::Snapshot, String> {
    interactions_snapshot(&app, &id)
}

#[tauri::command]
pub fn agent_respond(
    app: AppHandle,
    id: String,
    decision: crate::interactions::Decision,
) -> Result<crate::interactions::Snapshot, String> {
    respond_interaction(&app, &id, decision, "desktop")
}

/// Resolve the workspace for a new agent session: an explicit directory
/// must exist, otherwise the tab falls back to the user's home directory
/// (the historical default).
pub(crate) fn resolve_workspace(workspace: Option<String>) -> Result<std::path::PathBuf, String> {
    match workspace
        .map(|w| w.trim().to_owned())
        .filter(|w| !w.is_empty())
    {
        None => Ok(home_dir()),
        Some(dir) => {
            let path = std::path::PathBuf::from(&dir);
            if !path.is_dir() {
                return Err(format!("workspace is not a directory: {dir}"));
            }
            let canonical = std::fs::canonicalize(&path)
                .map_err(|e| format!("Cannot resolve the selected project: {e}"))?;
            // Keep Windows paths usable in CLI prompts and PowerShell LiteralPath.
            #[cfg(windows)]
            let canonical = {
                let text = canonical.display().to_string();
                if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
                    std::path::PathBuf::from(format!(r"\\{unc}"))
                } else {
                    std::path::PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text))
                }
            };
            Ok(canonical)
        }
    }
}

#[tauri::command]
pub fn agent_validate_workspace(workspace: Option<String>) -> Result<String, String> {
    let path = resolve_workspace(workspace)?;
    if !crate::app_context::readable(&path) {
        return Err(
            "Velum cannot list this folder. Choose another project or check Windows folder access."
                .into(),
        );
    }
    Ok(path.display().to_string())
}

/// Register a tab for headless turns, minting its stable muse session id
/// and binding its workspace directory. Replaces any session already
/// registered under `id`. A bad workspace leaves any existing session
/// untouched.
#[tauri::command]
#[allow(clippy::too_many_arguments)] // Preserve the named IPC arguments used by existing desktops.
pub fn agent_new(
    app: AppHandle,
    id: String,
    workspace: Option<String>,
    tab_id: Option<String>,
    provider: Option<Provider>,
    options: Option<RunOptions>,
    resume: Option<bool>,
    bot_id: Option<String>,
    task_id: Option<String>,
    skill_ids: Option<Vec<String>>,
) -> Result<NewInfo, String> {
    let state = app.state::<AgentState>();
    let workspace = resolve_workspace(workspace)?;
    let provider = provider.unwrap_or_default();
    let bot = bot_id
        .as_ref()
        .and_then(|id| app.state::<crate::bots::Store>().get(id).ok());
    let bot_id = bot.as_ref().map(|b| b.id.clone());
    // An explicit selection (including an empty one) wins; otherwise new
    // conversations start from the bot's default skills.
    let skill_ids = crate::skills::sanitize_selection(skill_ids.unwrap_or_else(|| {
        bot.as_ref()
            .map(|b| b.skill_ids.clone())
            .unwrap_or_default()
    }));
    let options = options.unwrap_or_default();
    options.validate(provider)?;
    let tab_id = tab_id.unwrap_or_else(|| id.clone());
    // A WebView reload can leave its native reader alive. Reattach to that
    // owner, including its pending approvals, instead of launching a rival.
    if resume.unwrap_or(false) {
        let sessions = state
            .sessions
            .lock()
            .map_err(|_| "Agent state unavailable.")?;
        if let Some((live_id, live)) = sessions
            .iter()
            .filter(|(_, live)| {
                live.tab_id == tab_id
                    && live.workspace == workspace
                    && live.provider == provider
                    && live.bot_id == bot_id
                    && live.task_id == task_id
            })
            .max_by_key(|(_, live)| live.registration)
        {
            if let Some(replay) = app
                .state::<crate::session_log::SessionLog>()
                .replay(live_id, 0)
            {
                let session_id = live
                    .session_id
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone();
                let yolo = live
                    .access
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .requested;
                let live_skills = live
                    .skill_ids
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone();
                return Ok(NewInfo {
                    live: Some(LiveInfo {
                        revision: replay.session.revision,
                        running: replay.session.running,
                        yolo,
                        terminal: state.terminal_owns(live),
                        skill_ids: live_skills.clone(),
                        queue: replay.session.queue,
                    }),
                    bot: live
                        .bot_identity
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .clone(),
                    id: live_id.clone(),
                    session_id,
                    skill_ids: live_skills,
                    workspace: workspace.display().to_string(),
                    workspace_notice: None,
                    restored: replay.events.into_iter().map(|entry| entry.event).collect(),
                    truncated: replay.truncated,
                });
            }
        }
    }
    let history = app.state::<crate::history::HistoryState>();
    let saved = if resume.unwrap_or(false) {
        history
            .load(&tab_id, &workspace.display().to_string(), provider)?
            .filter(|saved| saved.bot_id == bot_id)
    } else {
        None
    };
    let session_id = if let Some(saved) = &saved {
        saved.session_id.clone()
    } else {
        String::new()
    };
    let restored_mode = saved.as_ref().and_then(|s| s.permission_mode);
    let mut access = AccessState::new(&workspace, provider, restored_mode);
    // The provider mints new session IDs after the control handshake.
    access.fresh_session_pending = saved.is_none();
    let old = state
        .sessions
        .lock()
        .map_err(|_| "agent state is unavailable".to_string())?
        .insert(
            id.clone(),
            Arc::new(AgentSession {
                measurement_clock: Mutex::new(None),
                measurement: Mutex::new(None),
                tool_scope: Mutex::new(None),
                interactions: Mutex::new(None),
                registration: state.next_registration.fetch_add(1, Ordering::Relaxed),
                access: Mutex::new(access),
                bot_id: bot_id.clone(),
                bot_identity: Mutex::new(bot.as_ref().map(|p| p.identity())),
                task_id,
                shared_memory: Mutex::new(crate::memory::Session::default()),
                tab_id: tab_id.clone(),
                session_id: Mutex::new(session_id.clone()),
                provider,
                options: Mutex::new(options.clone()),
                skill_ids: Mutex::new(skill_ids.clone()),
                memory: Mutex::new(crate::memory::Session::default()),
                context_pack: Mutex::new(Default::default()),
                prompt_reuse: Mutex::new(Default::default()),
                workspace: workspace.clone(),
                child: Mutex::new(None),
                running: Mutex::new(false),
                queue: Mutex::new(saved.as_ref().map(|s| s.queue.clone()).unwrap_or_default()),
                prompt: Mutex::new(None),
            }),
        );
    if let Some(old) = old {
        old.stop();
    }
    app.state::<crate::session_log::SessionLog>()
        .register_provider(&id, workspace.display().to_string(), provider);
    app.state::<crate::session_log::SessionLog>()
        .configure(&id, options);
    let truncated = saved.as_ref().is_some_and(|saved| saved.truncated);
    let mut restored = saved.map(|saved| saved.events).unwrap_or_default();
    if session_id.is_empty() {
        restored.push(AgentEvent::UsageReset);
    }
    for event in &restored {
        app.state::<crate::session_log::SessionLog>()
            .record(&id, event);
    }
    history.bind(
        &id,
        tab_id,
        workspace.display().to_string(),
        provider,
        session_id.clone(),
    );
    history.bind_bot(&id, bot_id);
    if let Some(mode) = restored_mode {
        history.permission_mode(&id, mode);
        app.state::<crate::session_log::SessionLog>()
            .set_yolo(&id, mode);
    }
    if let Some(profile) = &bot {
        emit(
            &app,
            &id,
            AgentEvent::BotIdentity {
                bot: profile.identity(),
            },
        );
    }
    if truncated {
        history.mark_truncated(&id);
    }
    crate::remote::changed(&app);
    Ok(NewInfo {
        live: None,
        bot: bot.map(|p| p.identity()),
        id,
        session_id,
        skill_ids,
        workspace: workspace.display().to_string(),
        workspace_notice: crate::workspace_access::project_required(&workspace, provider, false)
            .then(|| crate::workspace_access::PROFILE_ROOT_GUIDANCE.into()),
        restored,
        truncated,
    })
}

pub(super) fn configuration_target<'a>(
    sessions: &'a HashMap<String, Arc<AgentSession>>,
    id: &str,
    by_tab: bool,
) -> Option<(&'a String, &'a Arc<AgentSession>)> {
    // A WebView reload can leave an older native session behind. Desktop model
    // controls belong to the most recently registered owner of that tab. Phone
    // controls carry an exact native ID and must continue targeting that ID.
    sessions
        .iter()
        .filter(|(key, session)| {
            if by_tab {
                session.tab_id == id
            } else {
                key.as_str() == id
            }
        })
        .max_by_key(|(_, session)| session.registration)
}

pub fn configure_session(
    app: &AppHandle,
    state: &AgentState,
    id: &str,
    options: RunOptions,
    by_tab: bool,
) -> Result<(), String> {
    let sessions = state
        .sessions
        .lock()
        .map_err(|_| "Agent state unavailable.")?;
    let (id, session) = configuration_target(&sessions, id, by_tab)
        .ok_or("Conversation is still starting. Try again in a moment.")?;
    if state.terminal_owns(session) {
        return Err("Close the continued terminal conversation before changing models.".into());
    }
    if *session
        .running
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
    {
        return Err("Wait for the current response or stop it before changing models.".into());
    }
    if !session
        .queue
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .items
        .is_empty()
    {
        return Err("Finish or clear queued messages before changing models.".into());
    }
    options.validate(session.provider)?;
    let model_changed = {
        let mut previous = session
            .options
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let changed = previous.model != options.model;
        *previous = options.clone();
        changed
    };
    if model_changed {
        *session
            .measurement
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        *session
            .measurement_clock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        emit(app, id, AgentEvent::UsageReset);
    }
    app.state::<crate::session_log::SessionLog>()
        .configure(id, options.clone());
    let _ = app.emit(
        "agent-options",
        serde_json::json!({"tab_id": session.tab_id, "options": options}),
    );
    crate::remote::changed(app);
    Ok(())
}

#[tauri::command]
pub fn agent_configure(
    app: AppHandle,
    state: State<AgentState>,
    tab_id: String,
    options: RunOptions,
) -> Result<(), String> {
    configure_session(&app, &state, &tab_id, options, true)
}

/// Replace a conversation's skill selection. Skills are read fresh at the
/// start of each turn, so unlike model changes this is safe mid-conversation
/// and simply applies from the next turn. Before the native session exists
/// the tab's saved selection still wins, because `agent_new` receives it.
#[tauri::command]
pub fn agent_configure_skills(
    app: AppHandle,
    state: State<AgentState>,
    tab_id: String,
    skill_ids: Vec<String>,
) -> Result<Vec<String>, String> {
    let skill_ids = crate::skills::sanitize_selection(skill_ids);
    let sessions = state
        .sessions
        .lock()
        .map_err(|_| "Agent state unavailable.")?;
    if let Some((_, session)) = configuration_target(&sessions, &tab_id, true) {
        *session
            .skill_ids
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = skill_ids.clone();
        let _ = app.emit(
            "agent-skills",
            serde_json::json!({"tab_id": tab_id, "skill_ids": skill_ids}),
        );
        crate::remote::changed(&app);
    }
    Ok(skill_ids)
}

pub fn session_skill_ids(state: &AgentState, tab_id: &str) -> Vec<String> {
    let Ok(sessions) = state.sessions.lock() else {
        return Vec::new();
    };
    configuration_target(&sessions, tab_id, false)
        .map(|(_, session)| {
            session
                .skill_ids
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
        })
        .unwrap_or_default()
}

pub(super) fn change_permissions(
    app: &AppHandle,
    id: &str,
    session: &AgentSession,
    yolo: bool,
) -> bool {
    let mut resume = session
        .session_id
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut access = session
        .access
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let changed = access.change(yolo, !resume.is_empty());
    if changed {
        *resume = String::new();
        *session
            .memory
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Default::default();
        *session
            .shared_memory
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Default::default();
        *session
            .context_pack
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Default::default();
        session
            .prompt_reuse
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .reset();
        app.state::<crate::history::HistoryState>()
            .resume_id(id, &resume);
        *session
            .measurement
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        *session
            .measurement_clock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        emit(app, id, AgentEvent::UsageReset);
        emit(app, id, AgentEvent::Notice { text: format!("Permission mode is now {}. The next turn starts a fresh provider conversation; the visible transcript is retained, but previous provider context is not replayed. Workspace checks were invalidated. Run Test agent access to verify this mode.", crate::workspace_access::mode(yolo)) });
    }
    let _ = app.emit(
        "agent-permissions",
        serde_json::json!({"tab_id": session.tab_id, "yolo": yolo}),
    );
    app.state::<crate::session_log::SessionLog>()
        .set_yolo(id, yolo);
    crate::remote::changed(app);
    changed
}

pub fn session_yolo(app: &AppHandle, id: &str) -> bool {
    let state = app.state::<AgentState>();
    let Ok(sessions) = state.sessions.lock() else {
        return false;
    };
    sessions
        .get(id)
        .map(|s| {
            s.access
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .requested
        })
        .unwrap_or(false)
}

#[tauri::command]
pub fn agent_set_permissions(
    app: AppHandle,
    state: State<AgentState>,
    id: String,
    yolo: bool,
) -> Result<serde_json::Value, String> {
    let sessions = state
        .sessions
        .lock()
        .map_err(|_| "Agent state unavailable.")?;
    let session = sessions.get(&id).ok_or("Conversation is still starting.")?;
    if state.terminal_owns(session) {
        return Err(
            "Close the continued terminal conversation before changing permissions.".into(),
        );
    }
    if *session
        .running
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
    {
        return Err("Wait for the current turn or stop it before changing permissions.".into());
    }
    if !session
        .queue
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .items
        .is_empty()
    {
        return Err("Finish or clear queued messages before changing permissions.".into());
    }
    let changed = change_permissions(&app, &id, session, yolo);
    Ok(serde_json::json!({"yolo": yolo, "new_session": changed, "checks_invalidated": changed}))
}

/// Stop the tab's running turn, if any. Always succeeds.
#[tauri::command]
pub fn agent_stop(app: AppHandle, state: State<AgentState>, id: String) -> Result<(), String> {
    {
        let sessions = state
            .sessions
            .lock()
            .map_err(|_| "Agent state unavailable.")?;
        if let Some(session) = sessions.get(&id) {
            let mut queue = session
                .queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if !queue.items.is_empty() {
                queue.pause("Stopped. Pending messages will wait until you resume the queue.");
                emit(
                    &app,
                    &id,
                    AgentEvent::QueueState {
                        queue: queue.clone(),
                        running: *session
                            .running
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner()),
                    },
                );
            }
        }
    }
    kill_session(&state, &id);
    Ok(())
}

/// Drop the tab's agent session, stopping any running turn and removing
/// its staged prompt. The muse-side session log is left on disk.
#[tauri::command]
pub fn agent_destroy(app: AppHandle, state: State<AgentState>, id: String) -> Result<(), String> {
    let session = state
        .sessions
        .lock()
        .ok()
        .and_then(|mut sessions| sessions.remove(&id));
    if let Some(session) = session {
        session.stop();
    }
    if let Err(error) = app
        .state::<crate::history::HistoryState>()
        .unbind(&id, &app.state::<crate::session_log::SessionLog>())
    {
        let _ = app.emit("history-status", Some(error));
    }
    app.state::<crate::session_log::SessionLog>().remove(&id);
    crate::remote::changed(&app);
    Ok(())
}
