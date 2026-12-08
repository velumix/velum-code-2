use super::*;

/// Run one prompt against the tab's provider and conversation.
/// When `yolo` is set, `--yolo` disables approval and sandboxing for the turn.
/// Pending messages are shared by desktop and phone and run in submission order.
#[tauri::command]
pub fn agent_send(
    app: AppHandle,
    state: State<AgentState>,
    id: String,
    prompt: String,
    yolo: bool,
    remote: Option<bool>,
) -> Result<TurnInfo, String> {
    send_inner(app, state, id, prompt, yolo, remote, false, None)
}

#[tauri::command]
pub fn agent_check_access(
    app: AppHandle,
    state: State<AgentState>,
    id: String,
    yolo: bool,
) -> Result<TurnInfo, String> {
    send_inner(
        app,
        state,
        id,
        "Check workspace access (Velum diagnostics)".into(),
        yolo,
        None,
        true,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn send_inner(
    app: AppHandle,
    state: State<AgentState>,
    id: String,
    prompt: String,
    yolo: bool,
    remote: Option<bool>,
    check_access: bool,
    queued_id: Option<String>,
) -> Result<TurnInfo, String> {
    crate::message_queue::validate_prompt(&prompt)?;
    // Serialize registration with stop/destroy and competing sends until
    // the new child is owned by this session.
    let sessions = state
        .sessions
        .lock()
        .map_err(|_| "agent state is unavailable".to_string())?;
    if state.updating.load(Ordering::SeqCst) {
        return Err("Velum is restarting to install an update. Try again after it reopens.".into());
    }
    if state.startup_pending() {
        return Err("Velum is checking for updates at startup. Try again when it opens.".into());
    }
    let session = sessions
        .get(&id)
        .ok_or_else(|| "agent session not found; reopen the tab".to_string())?;
    if state.terminal_owns(session) {
        return Err("This conversation is open in Terminal. Exit that terminal before sending another chat message.".into());
    }
    let running = *session
        .running
        .lock()
        .map_err(|_| "Agent state unavailable.")?;
    let (prompt, yolo, remote) = {
        let mut queue = session
            .queue
            .lock()
            .map_err(|_| "Message queue unavailable.")?;
        if let Some(message_id) = &queued_id {
            if running
                || queue.paused
                || queue
                    .items
                    .first()
                    .is_none_or(|item| &item.id != message_id)
            {
                return Err("The queued message is no longer ready to start.".into());
            }
            let item = &queue.items[0];
            (item.prompt.clone(), item.yolo, Some(item.remote))
        } else if running || queue.paused || !queue.items.is_empty() {
            if check_access || app.state::<crate::automation::Store>().managed(&id) {
                return Err("Wait for the current response and pending messages before starting this operation.".into());
            }
            let turn_id = queue.push(prompt, yolo, remote.unwrap_or(false))?;
            emit(
                &app,
                &id,
                AgentEvent::QueueState {
                    queue: queue.clone(),
                    running,
                },
            );
            return Ok(TurnInfo {
                id,
                turn_id,
                queued: true,
            });
        } else {
            (prompt, yolo, remote)
        }
    };
    let session = Arc::clone(session);
    let managed = app.state::<crate::automation::Store>().managed(&id);
    if managed
        && state
            .terminal_leases
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .any(|(_, path)| {
                std::fs::canonicalize(path).ok() == std::fs::canonicalize(&session.workspace).ok()
            })
    {
        return Err(
            "Close the continued terminal in this project before starting scheduled work.".into(),
        );
    }
    if sessions.iter().any(|(other_id, other)| {
        other_id != &id
            && *other
                .running
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
            && std::fs::canonicalize(&other.workspace).ok()
                == std::fs::canonicalize(&session.workspace).ok()
            && (managed || app.state::<crate::automation::Store>().managed(other_id))
    }) {
        return Err("Scheduled work and chat cannot run together in the same workspace. Wait for the current turn or stop it first.".into());
    }
    let bot = session
        .bot_id
        .as_ref()
        .and_then(|id| app.state::<crate::bots::Store>().get(id).ok());
    if bot.as_ref().is_some_and(|bot| !bot.enabled) {
        return Err("This bot is disabled. Enable it from Bots before starting work.".into());
    }
    let provider = session.provider;
    // Apply the requested mode even when workspace validation prevents launch.
    // A rejected Standard turn must not leave stale unrestricted diagnostics.
    change_permissions(&app, &id, &session, yolo);
    if !check_access
        && crate::workspace_access::project_required(&session.workspace, provider, yolo)
    {
        return Err(crate::workspace_access::PROFILE_ROOT_GUIDANCE.into());
    }
    let cli_path = provider.resolve().ok_or_else(|| provider.missing())?;
    let session_id = session
        .session_id
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    let workspace = &session.workspace;
    let probe = if check_access {
        let mut access = session
            .access
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        access.host = Some(crate::workspace_access::host_probe(workspace, true));
        let mut probe = crate::workspace_access::Probe::prepare(
            workspace,
            format!("{} agent tools", provider.label()),
            yolo,
            access.revision,
        );
        probe.report.running = true;
        access.agent = probe.report.clone();
        Some(probe)
    } else {
        None
    };
    let mut pending = PendingProbe {
        probe,
        session: Arc::clone(&session),
    };
    // Prompt via file so quoting/newlines can never corrupt argv.
    let turn_id = uuid::Uuid::new_v4().to_string();
    let staged = StagedPrompt(prompt_file(&turn_id));
    let file = &staged.0;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("failed to stage prompt: {e}"))?;
    }
    let options = session
        .options
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    let prepared_prompt = prompt::prepare_turn_prompt(
        &app,
        &id,
        &session,
        bot.as_ref(),
        pending.probe.as_ref(),
        &prompt,
        &turn_id,
        &session_id,
        &options,
        yolo,
        managed,
        remote,
        check_access,
    )?;
    let prompt::PreparedPrompt {
        text: prepared,
        memory_usage,
        memory_mode,
        action_context,
        pack_info,
        next_memory,
        next_shared,
        next_pack,
        next_reuse,
    } = prepared_prompt;
    std::fs::write(file, provider.input(&prepared))
        .map_err(|e| format!("failed to stage prompt: {e}"))?;

    let mut cmd = providers::exec_command(
        provider,
        &cli_path,
        &session_id,
        workspace,
        file,
        yolo,
        &options,
    )?;
    let usage_session = if matches!(provider, Provider::Codex | Provider::Muse) {
        session_id.clone()
    } else {
        String::new()
    };
    let usage_baseline = if usage_session.is_empty() {
        Some(crate::provider_usage::TurnUsage::zero())
    } else if provider == Provider::Codex {
        crate::provider_usage::codex_session_file(&usage_session)
            .and_then(|path| crate::provider_usage::codex_usage(&path, i64::MIN))
            .and_then(|usage| usage.total)
    } else {
        None
    };
    let muse_offset = if provider == Provider::Muse {
        crate::provider_usage::muse_session_file(&usage_session)
            .and_then(|path| std::fs::metadata(path).ok())
            .map(|m| m.len())
            .unwrap_or(0)
    } else {
        0
    };
    let started = std::time::Instant::now();
    let started_at = chrono::Utc::now().timestamp_millis();
    let measurement = Arc::new(Mutex::new(crate::tool_bridge::Measurement::new(
        provider, started_at,
    )));
    let tools = crate::tool_bridge::begin(
        &app,
        workspace,
        session.bot_id.clone(),
        measurement.clone(),
        started,
    )?;
    if let Some(tools) = tools.as_ref() {
        tools.configure(&mut cmd, provider)?;
        *session
            .tool_scope
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Arc::downgrade(&tools.scope));
    } else {
        *session
            .tool_scope
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }
    // Registration is configuration work; reset the host clock immediately
    // before spawn so it measures the same interval used by tokenRate.
    let started = std::time::Instant::now();
    let started_at = chrono::Utc::now().timestamp_millis();
    measurement
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .started_at_ms = started_at;
    if let Some(tools) = tools.as_ref() {
        tools.reset_clock(started);
    }
    *session
        .measurement_clock
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(started);
    *session
        .measurement
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(measurement.clone());
    let child = child_process::Child::spawn(&mut cmd).map_err(|e| {
        if let Some(probe) = pending.probe.as_mut() {
            session
                .access
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .agent = probe.finish();
        }
        format!("failed to launch `{}`: {e}", cli_path.display())
    })?;
    {
        let mut access = session
            .access
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        access.applied = Some(yolo);
        access.fresh_session_pending = false;
    }
    app.state::<crate::history::HistoryState>()
        .permission_mode(&id, yolo);

    let mut child = child;
    // Claude receives composer images as content blocks; anything else keeps
    // its path reference in the prompt text.
    let (images, skipped_images) = if provider == Provider::Claude && !check_access {
        crate::claude_control::attachments(&prompt, workspace)
    } else {
        (vec![], vec![])
    };
    let control = if matches!(
        provider,
        Provider::Muse | Provider::Codex | Provider::Claude
    ) {
        let input = child
            .stdin
            .take()
            .ok_or("Could not capture the provider's control input.")?;
        let (broker, controls) = crate::interactions::Broker::new(turn_id.clone());
        let client = match provider {
            Provider::Muse => {
                let muse = crate::muse_msp::Client::new(
                    input,
                    broker.clone(),
                    controls,
                    session_id.clone(),
                    workspace.display().to_string(),
                    prepared,
                    prompt.clone(),
                    options.clone(),
                    yolo,
                )?;
                crate::provider_control::Client::Muse(Box::new(muse))
            }
            Provider::Codex => {
                let codex = crate::codex_control::Client::new(
                    input,
                    broker.clone(),
                    controls,
                    session_id.clone(),
                    workspace.display().to_string(),
                    prepared,
                    options.clone(),
                    yolo,
                    usage_baseline.clone(),
                )?;
                crate::provider_control::Client::Codex(Box::new(codex))
            }
            _ => {
                let claude = crate::claude_control::Client::new(
                    input,
                    broker.clone(),
                    controls,
                    &prepared,
                    &images,
                )?;
                crate::provider_control::Client::Claude(Box::new(claude))
            }
        };
        *session
            .interactions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(broker);

        Some(client)
    } else {
        *session
            .interactions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        None
    };
    *session
        .memory
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = next_memory;
    *session
        .shared_memory
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = next_shared;
    *session
        .context_pack
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = next_pack;
    *session
        .prompt_reuse
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = next_reuse;
    let stdout = child.stdout.take().ok_or_else(|| {
        let _ = child.kill();
        "could not capture agent output".to_string()
    })?;
    let stderr = child.stderr.take();
    let output = child_process::Output::new(stdout, stderr)
        .map_err(|error| format!("Could not capture agent output: {error}"))?;
    let child = Arc::new(SharedChild::new(child));
    {
        *session
            .prompt
            .lock()
            .map_err(|_| "agent state is unavailable".to_string())? = Some(file.clone());
        *session
            .running
            .lock()
            .map_err(|_| "agent state is unavailable".to_string())? = true;
        // The child handle stays here so `agent_stop` can kill it; the
        // reader thread reaps it after EOF.
        *session
            .child
            .lock()
            .map_err(|_| "agent state is unavailable".to_string())? = Some(Arc::clone(&child));
    }
    if queued_id.is_some() {
        let mut queue = session
            .queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        queue.items.remove(0);
        emit(
            &app,
            &id,
            AgentEvent::QueueState {
                queue: queue.clone(),
                running: true,
            },
        );
    }
    if let Some(bot) = bot {
        let identity = bot.identity();
        let mut previous = session
            .bot_identity
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if previous.as_ref() != Some(&identity) {
            *previous = Some(identity.clone());
            emit(&app, &id, AgentEvent::BotIdentity { bot: identity });
        }
    }
    emit(
        &app,
        &id,
        AgentEvent::TurnStart {
            prompt,
            remote: remote.unwrap_or(false),
            queued: queued_id.is_some(),
        },
    );
    // Publish admission before allowing another sender or Stop to interleave.
    drop(sessions);
    emit(
        &app,
        &id,
        AgentEvent::TurnMetrics {
            measurement: measurement
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone(),
        },
    );
    emit(
        &app,
        &id,
        AgentEvent::MemoryContext {
            titles: memory_usage.titles,
            reasons: memory_usage.reasons,
            bytes: memory_usage.bytes,
            budget_bytes: memory_usage.budget_bytes,
        },
    );
    if let Some((hash, bytes, files, cached)) = pack_info {
        emit(
            &app,
            &id,
            AgentEvent::ContextPack {
                hash,
                bytes,
                files,
                cached,
            },
        );
    }
    if !skipped_images.is_empty() {
        emit(
            &app,
            &id,
            AgentEvent::Notice {
                text: format!(
                    "Sent as file references instead of images: {}.",
                    skipped_images.join("; ")
                ),
            },
        );
    }
    spawn_reader(
        app,
        id.clone(),
        session,
        staged,
        output,
        TurnContext {
            child,
            control,
            tools,
            measurement,
            probe: pending.probe.take(),
            memory_mode,
            action_context,
            started,
            started_at,
            usage_session,
            usage_baseline,
            muse_offset,
        },
    );
    Ok(TurnInfo {
        id,
        turn_id,
        queued: false,
    })
}

pub(super) fn start_next(app: &AppHandle, id: &str) {
    let state = app.state::<AgentState>();
    let next = {
        let sessions = state
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        sessions.get(id).and_then(|session| {
            if *session
                .running
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
            {
                return None;
            }
            let queue = session
                .queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            (!queue.paused)
                .then(|| queue.items.first().cloned())
                .flatten()
        })
    };
    let Some(next) = next else {
        return;
    };
    if let Err(error) = send_inner(
        app.clone(),
        state,
        id.into(),
        next.prompt,
        next.yolo,
        Some(next.remote),
        false,
        Some(next.id.clone()),
    ) {
        let sessions = app.state::<AgentState>();
        let sessions = sessions
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(session) = sessions.get(id) {
            let mut queue = session
                .queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if !queue.paused && queue.items.first().is_some_and(|item| item.id == next.id) {
                queue.pause(&format!("Could not start the queued message: {error}"));
                emit(
                    app,
                    id,
                    AgentEvent::QueueState {
                        queue: queue.clone(),
                        running: false,
                    },
                );
            }
        }
    }
}

pub fn queue_request(
    app: &AppHandle,
    id: &str,
    request: crate::message_queue::Request,
) -> Result<crate::message_queue::Snapshot, String> {
    let state = app.state::<AgentState>();
    let snapshot = {
        let sessions = state
            .sessions
            .lock()
            .map_err(|_| "Agent state unavailable.")?;
        let session = sessions.get(id).ok_or("Conversation is unavailable.")?;
        let mut queue = session
            .queue
            .lock()
            .map_err(|_| "Message queue unavailable.")?;
        if matches!(request, crate::message_queue::Request::Load {}) {
            return Ok(queue.clone());
        }
        queue.apply(request)?;
        let snapshot = queue.clone();
        emit(
            app,
            id,
            AgentEvent::QueueState {
                queue: snapshot.clone(),
                running: *session
                    .running
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()),
            },
        );
        snapshot
    };
    start_next(app, id);
    Ok(snapshot)
}

#[tauri::command]
pub fn agent_queue(
    app: AppHandle,
    id: String,
    request: crate::message_queue::Request,
) -> Result<crate::message_queue::Snapshot, String> {
    queue_request(&app, &id, request)
}
