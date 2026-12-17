use super::*;

pub(super) fn spawn_reader(
    app: AppHandle,
    id: String,
    session: Arc<AgentSession>,
    prompt: StagedPrompt,
    mut output: child_process::Output,
    context: TurnContext,
) {
    let TurnContext {
        child,
        mut control,
        tools,
        measurement,
        mut probe,
        memory_mode,
        action_context,
        started,
        started_at,
        usage_session,
        usage_baseline,
        muse_offset,
    } = context;
    // Both pipes are polled by the supervisor. Neither a blocked read nor a
    // stderr-thread join can prevent this turn from reaching its deadline.
    let stderr_tail: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let probe_errors: Arc<Mutex<HashMap<&'static str, crate::workspace_access::OperationFailure>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let probe_id = probe.as_ref().map(|p| p.id.clone());
    let permission_denied = Arc::new(std::sync::atomic::AtomicBool::new(false));

    std::thread::spawn(move || {
        let state = app.state::<AgentState>();
        let mut fold = Stream::new(session.provider);
        let mut turn_usage = None;
        let stdout_usage = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let muse_run = Arc::new(Mutex::new(None::<String>));
        // Exec does not stream context counters on stdout. Watch only this
        // thread's numeric metadata, and join before publishing completion.
        let (usage_stop, usage_receiver) = std::sync::mpsc::channel::<u64>();
        let usage_handle =
            (matches!(session.provider, Provider::Codex | Provider::Muse) && control.is_none()).then(|| {
                let app = app.clone();
                let session = Arc::clone(&session);
                let id = id.clone();
                let stdout_usage = Arc::clone(&stdout_usage);
                let muse_run = Arc::clone(&muse_run);
                let measurement = Arc::clone(&measurement);
                std::thread::spawn(move || {
                    let mut last = None;
                    let mut last_turn = None;
                    let mut last_total = None;
                    let mut known_session = usage_session.clone();
                    let mut baseline = usage_baseline;
                    let mut path = None;
                    let mut muse_usage = crate::provider_usage::MuseUsage::new(muse_offset);
                    loop {
                        let completed_ms =
                            match usage_receiver.recv_timeout(std::time::Duration::from_secs(1)) {
                                Ok(elapsed) => Some(elapsed),
                                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
                                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                                    Some(started.elapsed().as_millis().min(u64::MAX as u128) as u64)
                                }
                            };
                        if session.provider == Provider::Muse {
                            if path.is_none() {
                                path = crate::provider_usage::muse_session_file(&usage_session);
                            }
                            let run = muse_run.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
                            if let Some((path, run)) = path.as_deref().zip(run.as_deref()) {
                                let usage = if completed_ms.is_some() {
                                    muse_usage.finish(path, &usage_session, run)
                                } else {
                                    muse_usage.poll(path, &usage_session, run)
                                };
                                if let Some(mut usage) = usage {
                                    usage.elapsed_ms = Some(completed_ms.unwrap_or_else(|| {
                                        started.elapsed().as_millis().min(u64::MAX as u128) as u64
                                    }));
                                    let sessions = app.state::<AgentState>();
                                    let sessions = sessions.sessions.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                                    if sessions.get(&id).is_some_and(|s| Arc::ptr_eq(s, &session)) {
                                        measurement.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).observe_usage(
                                            usage.clone(),
                                            "Muse retained session records; current session and root run only",
                                        );
                                        emit(
                                            &app,
                                            &id,
                                            AgentEvent::Usage {
                                                context: muse_usage.context_estimate(),
                                                turn: Some(usage.clone()),
                                            },
                                        );
                                    }
                                    last_turn = Some(usage);
                                }
                            }
                            if completed_ms.is_some() {
                                return (last_turn, last_total, baseline);
                            }
                            continue;
                        }
                        let resume = session.session_id.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
                        if known_session != resume {
                            known_session = resume;
                            path = None;
                            last = None;
                            last_turn = None;
                            last_total = None;
                            baseline = Some(crate::provider_usage::TurnUsage::zero());
                        }
                        if path.is_none() && !known_session.is_empty() {
                            path = crate::provider_usage::codex_session_file(&known_session);
                        }
                        let snapshot = path
                            .as_deref()
                            .and_then(|p| crate::provider_usage::codex_usage(p, started_at));
                        if let Some(snapshot) =
                            snapshot.filter(|s| last.as_ref() != Some(&s.context))
                        {
                            let elapsed_ms = completed_ms.unwrap_or_else(|| {
                                started.elapsed().as_millis().min(u64::MAX as u128) as u64
                            });
                            let turn = snapshot
                                .total
                                .as_ref()
                                .zip(baseline.as_ref())
                                .map(|(total, baseline)| total.since(baseline, elapsed_ms));
                            let state = app.state::<AgentState>();
                            let sessions = state.sessions.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                            if sessions.get(&id).is_some_and(|s| Arc::ptr_eq(s, &session)) {
                                {
                                    let mut measured = measurement.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                                    if !stdout_usage.load(Ordering::Relaxed) {
                                        if let Some(usage) = turn.clone() {
                                            measured.observe_usage(
                                                usage,
                                                "Codex retained session delta; launch baseline excludes earlier turns",
                                            );
                                        }
                                    }
                                }
                                emit(
                                    &app,
                                    &id,
                                    AgentEvent::Usage {
                                        context: Some(snapshot.context.clone()),
                                        turn: (!stdout_usage.load(Ordering::Relaxed))
                                            .then(|| turn.clone())
                                            .flatten(),
                                    },
                                );
                            }
                            last = Some(snapshot.context);
                            last_total = snapshot.total;
                            if turn.is_some() {
                                last_turn = turn;
                            }
                        }
                        if let Some(elapsed_ms) = completed_ms {
                            if let Some(turn) = last_turn.as_mut() {
                                turn.elapsed_ms = Some(elapsed_ms);
                                let state = app.state::<AgentState>();
                                let sessions = state.sessions.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                                if !stdout_usage.load(Ordering::Relaxed)
                                    && sessions.get(&id).is_some_and(|s| Arc::ptr_eq(s, &session))
                                {
                                    emit(
                                        &app,
                                        &id,
                                        AgentEvent::Usage {
                                            context: None,
                                            turn: Some(turn.clone()),
                                        },
                                    );
                                }
                            }
                            return (last_turn, last_total, baseline);
                        }
                    }
                })
            });
        let mut supervisor = Supervisor::new(started);
        let mut supervisor_failure = None;
        let mut terminal_cleanup = false;
        let mut exit = None;
        let mut terminal = None;
        let mut memory_filter = crate::memory::Filter::default();
        let mut final_proposal = None;
        let mut invalid_proposal = false;
        let mut bot_output = crate::bot_actions::Output::default();
        let mut final_action = None;
        let mut invalid_action = false;
        let mut answer = String::new();
        let mut si_tool_calls: usize = 0;
        let mut si_tool_errors: usize = 0;
        let mut si_did_skill_manage = false;
        let mut si_did_memory_manage = false;
        let mut si_skills_viewed: Vec<String> = Vec::new();
        let mut beads_touched = false;
        let is_bot_run = id.starts_with("bot-run-");
        let beads_audit_enabled = !is_bot_run
            && probe_id.is_none()
            && !id.starts_with("subagent-")
            && !id.starts_with("routine-");
        let beads_before_dirty = if beads_audit_enabled {
            crate::beads_policy::snapshot_dirty_files(&session.workspace)
        } else {
            std::collections::BTreeSet::new()
        };
        let mut last_live_push = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(2))
            .unwrap_or_else(std::time::Instant::now);
        let mut action_error = None;
        let mut action_report = None;
        let mut interaction_revision = u64::MAX;
        let mut interaction_notified = std::collections::HashSet::new();
        'reader: loop {
            let batch = match output.poll() {
                Ok(batch) => batch,
                Err(error) => {
                    supervisor_failure = Some(format!(
                        "Could not read {} output: {error}. Check the Terminal view, then retry.",
                        session.provider.label()
                    ));
                    break;
                }
            };
            for line in batch.stderr {
                if let Some(id) = &probe_id {
                    for error in crate::workspace_access::error_evidence(id, &line) {
                        probe_errors
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .insert(error.operation, error);
                    }
                }
                if headless_permission_denied(&line) {
                    permission_denied.store(true, Ordering::Relaxed);
                }
                let mut tail = stderr_tail
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                tail.push(line.chars().take(4000).collect());
                let len = tail.len();
                if len > STDERR_TAIL_LINES {
                    tail.drain(..len - STDERR_TAIL_LINES);
                }
            }
            for line in batch.stdout {
                if let Some(probe) = probe.as_mut() {
                    probe.observe_line(session.provider, &line);
                }
                let events = if let Some(client) = control.as_mut() {
                    match client.observe_line(&line) {
                        Ok(events) => events,
                        Err(error) => {
                            if client.broker().snapshot().active {
                                supervisor_failure = Some(error);
                            }
                            break 'reader;
                        }
                    }
                } else {
                    fold.fold_line(&line)
                };
                if let Some(client) = control.as_ref() {
                    fold.session_id.clone_from(client.session_id());
                    fold.run_id.clone_from(client.run_id());
                    if let Some(effective) = client.effective() {
                        session
                            .access
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .restrictions = effective.clone();
                    }
                }
                {
                    let mut measured = measurement
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    let elapsed = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
                    if !events.is_empty() && measured.first_event_ms.is_none() {
                        measured.first_event_ms = Some(elapsed);
                    }
                    if events.iter().any(
                        |e| matches!(e, AgentEvent::AssistantDelta { text } if !text.is_empty()),
                    ) && measured.first_output_ms.is_none()
                    {
                        measured.first_output_ms = Some(elapsed);
                    }
                    measured.elapsed_ms = elapsed;
                }
                if fold.run_id.is_some() {
                    *muse_run
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) = fold.run_id.clone();
                }
                if let Some(resume_id) = &fold.session_id {
                    let mut previous = session
                        .session_id
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    let mut access = session
                        .access
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    let session_changed = access.observe_session(&previous, resume_id);
                    if session_changed {
                        if let Some(probe) = probe.as_mut() {
                            probe.report.revision = access.revision;
                            access.agent = probe.report.clone();
                        }
                    }
                    *previous = resume_id.clone();
                    drop(access);
                    drop(previous);
                    if session_changed {
                        session
                            .prompt_reuse
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .reset();
                        *session
                            .context_pack
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Default::default();
                    }
                    app.state::<crate::history::HistoryState>()
                        .resume_id(&id, resume_id);
                }
                for mut event in events {
                    if let AgentEvent::Usage {
                        turn: Some(usage), ..
                    } = &mut event
                    {
                        // Exec completion describes this turn, including resume.
                        // Session-log totals are only a fallback/live estimate.
                        usage.elapsed_ms =
                            Some(started.elapsed().as_millis().min(u64::MAX as u128) as u64);
                        turn_usage = Some(usage.clone());
                        let mut measured = measurement
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        stdout_usage.store(true, Ordering::Relaxed);
                        measured.observe_usage(
                            usage.clone(),
                            "provider stdout completion/step counters",
                        );
                    }
                    if matches!(&event, AgentEvent::ToolEnd { reason: Some(reason), .. } | AgentEvent::TurnEnd { reason: Some(reason), .. } if headless_permission_denied(reason))
                    {
                        permission_denied.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                    if action_context.is_some() {
                        if let AgentEvent::AssistantDelta { text } = &mut event {
                            *text = bot_output.push(text);
                            if text.is_empty() {
                                continue;
                            }
                        }
                        if let AgentEvent::TurnEnd {
                            text: Some(text), ..
                        } = &mut event
                        {
                            let mut output = crate::bot_actions::Output::default();
                            let mut clean = output.push(text);
                            clean.push_str(&output.finish());
                            *text = clean;
                            final_action = output.action;
                            final_proposal = output.memory;
                            invalid_action |= output.action_invalid;
                            invalid_proposal |= output.memory_invalid;
                        }
                    } else if memory_mode != crate::memory::Capture::Manual {
                        if let AgentEvent::AssistantDelta { text } = &mut event {
                            *text = memory_filter.push(text);
                            if text.is_empty() {
                                continue;
                            }
                        }
                        if let AgentEvent::TurnEnd {
                            text: Some(text), ..
                        } = &mut event
                        {
                            let (clean, proposal, invalid) = crate::memory::clean_final(text);
                            *text = clean;
                            final_proposal = proposal;
                            invalid_proposal |= invalid;
                        }
                    }
                    match &event {
                        AgentEvent::AssistantDelta { text } => {
                            if answer.len() < 16000 {
                                let remaining = 16000 - answer.len();
                                let mut take = text.len().min(remaining);
                                while take > 0 && !text.is_char_boundary(take) {
                                    take -= 1;
                                }
                                answer.push_str(&text[..take]);
                            }
                            if is_bot_run
                                && last_live_push.elapsed() >= std::time::Duration::from_millis(600)
                            {
                                last_live_push = std::time::Instant::now();
                                crate::automation::update_live(
                                    &app,
                                    &id,
                                    Some("Writing response…"),
                                    Some(&answer),
                                );
                            }
                        }
                        AgentEvent::ToolStart { name, detail, .. } => {
                            si_tool_calls = si_tool_calls.saturating_add(1);
                            let low = name.to_ascii_lowercase();
                            if low.contains("beads_manage")
                                || low.contains("beads_hook")
                                || low.contains("beads_convoy")
                            {
                                beads_touched = true;
                            }
                            if low.contains("skill_manage") {
                                si_did_skill_manage = true;
                            } else if low.contains("memory_manage") {
                                si_did_memory_manage = true;
                            } else if low.contains("skill_view") {
                                if let Some(d) = detail.as_deref() {
                                    let trimmed = d.trim();
                                    if !trimmed.is_empty() && si_skills_viewed.len() < 8 {
                                        si_skills_viewed.push(trimmed.chars().take(48).collect());
                                    }
                                }
                            }
                            if is_bot_run {
                                last_live_push = std::time::Instant::now();
                                let status = detail
                                    .as_deref()
                                    .filter(|d| !d.trim().is_empty())
                                    .map(|d| format!("Running {name}: {d}"))
                                    .unwrap_or_else(|| format!("Running {name}…"));
                                crate::automation::update_live(
                                    &app,
                                    &id,
                                    Some(&status),
                                    Some(&answer),
                                );
                            }
                        }
                        AgentEvent::ToolEnd { status, .. } => {
                            let low = status.to_ascii_lowercase();
                            if low == "failed" || low == "error" || low == "denied" {
                                si_tool_errors = si_tool_errors.saturating_add(1);
                            }
                            if is_bot_run {
                                last_live_push = std::time::Instant::now();
                                crate::automation::update_live(
                                    &app,
                                    &id,
                                    Some("Thinking…"),
                                    Some(&answer),
                                );
                            }
                        }
                        AgentEvent::TurnEnd {
                            text: Some(text), ..
                        } if !text.is_empty() => answer = text.chars().take(16000).collect(),
                        _ => {}
                    }
                    if matches!(event, AgentEvent::TurnEnd { .. }) {
                        terminal = Some(event);
                    } else if state.sessions.lock().ok().is_some_and(|sessions| {
                        sessions
                            .get(&id)
                            .is_some_and(|current| Arc::ptr_eq(current, &session))
                    }) {
                        emit(&app, &id, event);
                    }
                }
            }
            if let Some(client) = control.as_mut() {
                if client.broker().snapshot().active {
                    if let Err(error) = client.poll() {
                        supervisor_failure = Some(error);
                        break;
                    }
                }
                let snapshot = client.broker().snapshot();
                if snapshot.revision != interaction_revision {
                    let mut new_request = false;
                    for request in snapshot
                        .requests
                        .iter()
                        .filter(|request| request.status == "pending")
                    {
                        // Mark every pending request, not just the first new
                        // one: `any` would short-circuit and re-notify later.
                        new_request |=
                            interaction_notified.insert((request.id.clone(), request.revision));
                    }
                    if new_request {
                        crate::desktop::notify_turn(&app, &session.tab_id, "awaiting_review");
                    }
                    interaction_revision = snapshot.revision;
                    publish_interactions(&app, &id, client.broker());
                }
            }
            let waiting = control
                .as_ref()
                .is_some_and(|client| client.broker().waiting());
            if waiting {
                supervisor.warned = false;
            }
            let status = match child.status() {
                Ok(status) => status,
                Err(error) => {
                    supervisor_failure = Some(format!(
                        "Could not check {} process: {error}. Check the Terminal view, then retry.",
                        session.provider.label()
                    ));
                    break;
                }
            };
            if let child_process::Status::Exited(code) = status {
                exit = Some(code);
            }
            match supervisor.observe(
                std::time::Instant::now(),
                batch.activity || waiting,
                terminal.is_some() && control.as_ref().is_none_or(|client| client.settling()),
                status,
                output.closed(),
            ) {
                Supervision::Continue => {}
                Supervision::Warn => {
                    let sessions = state
                        .sessions
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if sessions
                        .get(&id)
                        .is_some_and(|live| Arc::ptr_eq(live, &session))
                    {
                        emit(&app, &id, AgentEvent::Notice {
                            text: format!("No output from {} for 2 minutes — still waiting. You can stop the turn and retry, or check the Terminal view.", session.provider.label()),
                        });
                    }
                }
                Supervision::Expired => {
                    supervisor_failure = Some(format!("{} produced no output for 10 minutes, so the turn was stopped. Check the Terminal view for sign-in or setup issues, then retry.", session.provider.label()));
                    // This handle belongs to this turn, regardless of which
                    // conversation is currently registered under the tab id.
                    child.stop();
                    if let Some(tools) = tools.as_ref() {
                        tools.scope.revoked.store(true, Ordering::Relaxed);
                    }
                    // Drain buffered output before resolving status: a
                    // completion racing with the timeout must still win.
                    continue;
                }
                Supervision::Finish => {
                    terminal_cleanup =
                        status == child_process::Status::Running && terminal.is_some();
                    break;
                }
            }
            if !batch.activity {
                std::thread::sleep(std::time::Duration::from_millis(PROCESS_POLL_MS));
            }
        }
        // A cleanly finished turn hands its process tree to the background so
        // long-running commands (servers, builds) keep running and can be
        // checked by a later turn. A stopped, timed-out, crashed or
        // still-settling turn keeps whole-tree cleanup.
        let clean_exit = exit == Some(Some(0))
            && supervisor_failure.is_none()
            && terminal.as_ref().is_none_or(
                |e| matches!(e, AgentEvent::TurnEnd { status, .. } if status == "completed"),
            );
        if clean_exit {
            child.release();
            output.drain_in_background();
        } else {
            child.stop();
        }
        if let Some(client) = control.as_ref() {
            client
                .broker()
                .close("This turn has ended. Its requests can no longer be answered.");
            publish_interactions(&app, &id, client.broker());
        }
        let headless_denial = session.provider == Provider::Antigravity
            && permission_denied.load(std::sync::atomic::Ordering::Relaxed);
        let policy_tool_events = if headless_denial {
            fold.permission_denied()
        } else {
            vec![]
        };
        let probe_report = if let Some(mut probe) = probe {
            if let Ok(errors) = probe_errors.lock() {
                for error in errors.values() {
                    probe.record_failure(error);
                }
            }
            if headless_denial {
                probe.permission_denied();
            }
            Some(probe.finish())
        } else {
            None
        };
        let restrictions = if session.provider == Provider::Codex {
            let resume = session
                .session_id
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            Some(crate::workspace_access::codex_restrictions(&resume))
        } else {
            None
        };
        let turn_elapsed = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
        let _ = usage_stop.send(turn_elapsed);
        if let Some(handle) = usage_handle {
            if let Ok((usage, total, baseline)) = handle.join() {
                if session.provider == Provider::Codex {
                    if let Some(reported) = turn_usage.as_ref() {
                        turn_usage = Some(crate::provider_usage::codex_completion(
                            reported,
                            total.as_ref(),
                            baseline.as_ref(),
                            turn_elapsed,
                        ));
                    } else {
                        turn_usage = usage;
                    }
                } else if turn_usage.is_none() {
                    turn_usage = usage;
                }
            }
        }
        if let Some(usage) = turn_usage.as_mut() {
            usage.elapsed_ms = Some(turn_elapsed);
        }
        {
            let mut measured = measurement
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            measured.elapsed_ms = turn_elapsed;
            measured.finished = true;
            measured.counters = turn_usage.clone();
            measured.counter_source = if turn_usage.is_none() { "not reported" } else {
                match session.provider {
                    Provider::Muse => "Muse retained session records; current session and root run only",
                    Provider::Codex => "Codex completion or retained session delta; launch baseline excludes earlier turns",
                    Provider::Claude => "Claude Code result usage for this turn",
                    Provider::Antigravity => "Antigravity per-step provider accounting for this turn",
                    Provider::Bonsai => "Bonsai local llama-server per-step accounting for this turn",
                    Provider::OpenCode => "OpenCode step accounting for this turn",
                    Provider::SubQ => "SubQ step accounting for this turn",
                    Provider::MiMo => "MiMo Code step accounting for this turn",
                    Provider::SillyTavern => "SillyTavern step accounting for this turn",
                    Provider::Hermes => "Hermes Agent stream-json result accounting for this turn",
                }
            }.into();
        }
        drop(tools);
        let tail = stderr_tail
            .lock()
            .ok()
            .map(|tail| tail.join("\n"))
            .filter(|tail| !tail.trim().is_empty());
        terminal = Some(resolve_terminal(
            session.provider,
            terminal,
            exit,
            supervisor_failure,
            terminal_cleanup,
            tail,
        ));
        if session.provider == Provider::Antigravity {
            mark_permission_blocked(
                &mut terminal,
                permission_denied.load(std::sync::atomic::Ordering::Relaxed),
            );
        }
        if control.as_ref().is_some_and(|client| client.denied()) {
            if let Some(AgentEvent::TurnEnd { status, reason, .. }) = terminal.as_mut() {
                if status == "completed" {
                    *status = "blocked".into();
                    *reason = Some("A permission request was declined or cancelled. Review the partial work before continuing; queued and scheduled work is paused.".into());
                }
            }
        }
        drop(prompt);
        if let Ok(mut prompt) = session.prompt.lock() {
            prompt.take();
        }
        // Completion is visible only after the process is reaped and the
        // next turn can be accepted. Keep registration locked through the
        // terminal event so a competing phone/desktop send cannot overtake it.
        let sessions = state
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let current = {
            sessions
                .get(&id)
                .is_some_and(|current| Arc::ptr_eq(current, &session))
        };
        if let Ok(mut active) = session.child.lock() {
            if active
                .as_ref()
                .is_some_and(|active| Arc::ptr_eq(active, &child))
            {
                active.take();
            }
        }
        *session
            .running
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = false;
        {
            let mut access = session
                .access
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(report) = probe_report {
                access.agent = report;
            }
            if let Some(restrictions) = restrictions {
                access.restrictions = restrictions;
            }
        }
        let run_usage = turn_usage.clone();
        let mut outcome = None;
        let mut pending_wakes = Vec::new();
        if current {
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
                AgentEvent::Usage {
                    context: None,
                    turn: Some(turn_usage.unwrap_or(crate::provider_usage::TurnUsage {
                        elapsed_ms: Some(turn_elapsed),
                        ..Default::default()
                    })),
                },
            );
            let tail = if action_context.is_some() {
                bot_output.finish()
            } else {
                memory_filter.finish()
            };
            if !tail.is_empty() {
                if answer.len() < 16000 {
                    let remaining = 16000 - answer.len();
                    let mut take = tail.len().min(remaining);
                    while take > 0 && !tail.is_char_boundary(take) {
                        take -= 1;
                    }
                    answer.push_str(&tail[..take]);
                }
                emit(&app, &id, AgentEvent::AssistantDelta { text: tail });
            }
            if !matches!(&terminal,Some(AgentEvent::TurnEnd{status,..}) if status=="completed") {
                // A failed CLI may never have accepted its input. Re-send
                // relevant context next time rather than trusting its history.
                *session
                    .memory
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                    crate::memory::Session::default();
                *session
                    .shared_memory
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                    crate::memory::Session::default();
                *session
                    .context_pack
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = Default::default();
            }
            if matches!(&terminal,Some(AgentEvent::TurnEnd{status,..}) if status=="completed") {
                let bad_memory =
                    memory_filter.invalid || invalid_proposal || bot_output.memory_invalid;
                if bad_memory {
                    emit(
                        &app,
                        &id,
                        AgentEvent::Notice {
                            text: "An incomplete or oversized memory suggestion was skipped."
                                .into(),
                        },
                    );
                }
                let valid_memory = !bad_memory;
                if let Some(proposal) = final_proposal
                    .or(bot_output.memory)
                    .or(memory_filter.proposal)
                    .filter(|_| valid_memory)
                {
                    let private = session
                        .bot_id
                        .as_ref()
                        .map(|id| app.state::<crate::bots::Store>().memory(id))
                        .transpose();
                    let capture = private.and_then(|private| {
                        let global = app.state::<crate::memory::Store>();
                        private.as_deref().unwrap_or(&global).capture(
                            &session.workspace.display().to_string(),
                            &proposal,
                            memory_mode,
                            session.provider.label(),
                        )
                    });
                    match capture {
                        Ok(count) if count > 0 => {
                            crate::memory::changed(&app);
                            emit(&app,&id,AgentEvent::Notice{text:format!("{count} memory note(s) added to the vault. Open Memory to view them.")});
                        }
                        Err(error) => emit(
                            &app,
                            &id,
                            AgentEvent::Notice {
                                text: format!("Memory: {error}"),
                            },
                        ),
                        _ => {}
                    }
                }
                if let Some(context) = &action_context {
                    // Prefer a complete, valid TurnEnd action if the provider
                    // supplied one; otherwise fall back to the streamed parser.
                    let chosen_action = if !invalid_action && final_action.is_some() {
                        Ok(final_action)
                    } else if invalid_action || bot_output.action_invalid {
                        Err("Incomplete or duplicate bot actions were skipped. The board was not changed.".to_owned())
                    } else {
                        Ok(bot_output.action)
                    };
                    match chosen_action {
                        Err(text) => {
                            action_error = Some(text.clone());
                            emit(&app, &id, AgentEvent::Notice { text });
                        }
                        Ok(Some(action)) => {
                            let result = crate::bot_actions::apply(
                                &app,
                                &session.workspace.display().to_string(),
                                &id,
                                context,
                                &action,
                            );
                            let text = match result {
                                Ok((text, wakes)) => {
                                    pending_wakes = wakes;
                                    action_report = Some(text.clone());
                                    text
                                }
                                Err(e) => {
                                    let text = format!("Bot actions: {e}");
                                    action_error = Some(text.clone());
                                    text
                                }
                            };
                            emit(&app, &id, AgentEvent::Notice { text });
                        }
                        Ok(None) => {}
                    }
                }
            }
            for event in policy_tool_events {
                emit(&app, &id, event);
            }
            if let Some(event) = terminal {
                if matches!(&event, AgentEvent::TurnEnd { status, .. } if status != "completed") {
                    let mut queue = session
                        .queue
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if !queue.items.is_empty() {
                        queue.pause(
                            "The previous response stopped or failed. Review it before resuming.",
                        );
                        emit(
                            &app,
                            &id,
                            AgentEvent::QueueState {
                                queue: queue.clone(),
                                running: false,
                            },
                        );
                    }
                }
                emit(&app, &id, event.clone());
                if let AgentEvent::TurnEnd { status, reason, .. } = event {
                    outcome = Some((status, reason));
                }
            }
        }
        drop(sessions);
        if let Some((status, reason)) = outcome {
            crate::desktop::notify_turn(&app, &session.tab_id, &status);
            if let Err(error) = crate::automation::finish(
                &app,
                &id,
                if action_error.is_some() {
                    "review"
                } else {
                    &status
                },
                &answer,
                action_error.or(action_report).or(reason.clone()),
                run_usage.as_ref(),
            ) {
                emit(
                    &app,
                    &id,
                    AgentEvent::Notice {
                        text: format!("Could not finish the scheduled run: {error}"),
                    },
                );
            }
            if let Err(error) =
                crate::routines::finish(&app, &id, &status, &answer, reason, run_usage.as_ref())
            {
                emit(
                    &app,
                    &id,
                    AgentEvent::Notice {
                        text: format!("Could not finish the routine run: {error}"),
                    },
                );
            }
            crate::team::finish_reply(&app, &id, &status, &answer);
            // Dispatch deferred `Action::Ask` teammate wakes after `sessions`
            // is unlocked and `finish_reply` has posted/cleaned up this turn.
            crate::bot_actions::dispatch_wakes(
                &app,
                &session.workspace.display().to_string(),
                pending_wakes,
            );
            if status == "completed" {
                if !is_bot_run
                    && probe_id.is_none()
                    && !id.starts_with("subagent-")
                    && !id.starts_with("routine-")
                {
                    crate::self_improve::observe_completed_turn(
                        &app,
                        crate::self_improve::TurnObservation {
                            session_id: id.clone(),
                            workspace: session.workspace.display().to_string(),
                            provider: session.provider,
                            model: None,
                            tool_calls: si_tool_calls,
                            tool_errors: si_tool_errors,
                            did_skill_manage: si_did_skill_manage,
                            did_memory_manage: si_did_memory_manage,
                            skills_viewed: si_skills_viewed,
                            user_prompt: String::new(),
                            assistant_answer: answer.clone(),
                        },
                    );
                    let bot_name = session.bot_id.as_deref().and_then(|bid| {
                        app.state::<crate::bots::Store>()
                            .get(bid)
                            .ok()
                            .map(|b| b.name)
                    });
                    let agent_id =
                        crate::beads::canonical_agent_id(session.provider, bot_name.as_deref());
                    if let Some(notice) = crate::beads_policy::observe_completed_turn(
                        &app,
                        crate::beads_policy::TurnComplianceCheck {
                            session_id: id.clone(),
                            workspace: session.workspace.clone(),
                            agent_id,
                            user_prompt: String::new(),
                            before_dirty: beads_before_dirty,
                            beads_touched,
                        },
                    ) {
                        emit(&app, &id, AgentEvent::Notice { text: notice });
                    }
                }
                // If the user sent a mid-turn steer after the last tool call, promote
                // it into the front of the queue so it runs immediately next.
                let leftover_steers: Vec<String> = session
                    .steer_inbox
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .drain(..)
                    .collect();
                if !leftover_steers.is_empty() {
                    let combined = leftover_steers.join("\n\n");
                    let yolo = session
                        .access
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .requested;
                    let mut queue = session
                        .queue
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if queue.push(combined, yolo, false).is_ok() {
                        emit(
                            &app,
                            &id,
                            AgentEvent::QueueState {
                                queue: queue.clone(),
                                running: false,
                            },
                        );
                    }
                }
                start_next(&app, &id);
            }
        }
    });
}
