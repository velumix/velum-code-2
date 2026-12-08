use super::*;

impl AgentState {
    pub fn reserve_terminal(
        &self,
        app: &AppHandle,
        tab: &str,
    ) -> Result<TerminalContinuation, String> {
        let sessions = self
            .sessions
            .lock()
            .map_err(|_| "Agent state unavailable.")?;
        if self.work_blocked() {
            return Err("Velum is not ready to start a terminal.".into());
        }
        let session = sessions
            .values()
            .filter(|s| s.tab_id == tab)
            .max_by_key(|s| s.registration)
            .ok_or("Open the saved chat before continuing in terminal.")?;
        if !matches!(
            session.provider,
            Provider::Muse | Provider::Claude | Provider::Antigravity | Provider::Bonsai
        ) {
            return Err("Terminal continuation is unavailable for this provider.".into());
        }
        if *session
            .running
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            || session
                .child
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .is_some()
        {
            return Err(
                "Stop the headless turn and wait for it to finish before continuing in terminal."
                    .into(),
            );
        }
        if !session
            .queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .items
            .is_empty()
        {
            return Err("Finish or clear queued messages before continuing in terminal.".into());
        }
        if sessions.iter().any(|(id, other)| {
            *other
                .running
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                && other.workspace == session.workspace
                && app.state::<crate::automation::Store>().managed(id)
        }) {
            return Err(
                "Wait for scheduled work in this project before opening a continued terminal."
                    .into(),
            );
        }
        let session_id = session
            .session_id
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        uuid::Uuid::parse_str(&session_id)
            .map_err(|_| "This conversation has no saved provider session yet.")?;
        let key = format!("{}:{session_id}", session.provider.command());
        let mut leases = self
            .terminal_leases
            .lock()
            .map_err(|_| "Terminal ownership unavailable.")?;
        if leases.contains_key(&key) || leases.values().any(|(owner, _)| owner == tab) {
            return Err("This conversation is already open in a terminal.".into());
        }
        leases.insert(key.clone(), (tab.into(), session.workspace.clone()));
        let options = session
            .options
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        Ok(TerminalContinuation {
            provider: session.provider,
            options,
            workspace: session.workspace.clone(),
            session_id,
            lease: TerminalLease {
                tab_id: tab.into(),
                key,
                leases: self.terminal_leases.clone(),
            },
        })
    }

    pub(super) fn terminal_owns(&self, session: &AgentSession) -> bool {
        let key = format!(
            "{}:{}",
            session.provider.command(),
            session
                .session_id
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        );
        self.terminal_leases
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .any(|(id, (tab, _))| id == &key || tab == &session.tab_id)
    }

    pub fn set_startup_pending(&self, pending: bool) {
        self.startup_pending.store(pending, Ordering::SeqCst);
    }

    pub fn startup_pending(&self) -> bool {
        self.startup_pending.load(Ordering::SeqCst)
    }

    pub fn work_blocked(&self) -> bool {
        self.startup_pending() || self.updating.load(Ordering::SeqCst)
    }

    /// Registration and update admission share the sessions lock. A queued,
    /// remote, or scheduled send cannot slip between the idle check and restart.
    pub fn begin_update(&self) -> Result<(), String> {
        let sessions = self
            .sessions
            .lock()
            .map_err(|_| "Agent state unavailable.")?;
        if !self
            .terminal_leases
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_empty()
        {
            return Err(
                "Close continued terminal conversations before restarting to update.".into(),
            );
        }
        for session in sessions.values() {
            let running = *session
                .running
                .lock()
                .map_err(|_| "Agent state unavailable.")?;
            let queue = session
                .queue
                .lock()
                .map_err(|_| "Message queue unavailable.")?;
            if running || (!queue.paused && !queue.items.is_empty()) {
                return Err("Finish or stop running conversations and pause pending queues before restarting to update.".into());
            }
        }
        self.updating.store(true, Ordering::SeqCst);
        Ok(())
    }

    pub fn cancel_update(&self) {
        self.updating.store(false, Ordering::SeqCst);
    }

    pub fn measurement(&self, id: &str, workspace: &std::path::Path) -> Option<serde_json::Value> {
        let session = self.sessions.lock().ok()?.get(id)?.clone();
        if std::fs::canonicalize(&session.workspace).ok()?
            != std::fs::canonicalize(workspace).ok()?
        {
            return None;
        }
        let measurement = session.measurement.lock().ok()?.clone()?;
        let mut measurement = measurement.lock().ok()?.clone();
        if !measurement.finished {
            if let Some(clock) = session.measurement_clock.lock().ok()?.as_ref() {
                measurement.elapsed_ms = clock.elapsed().as_millis().min(u64::MAX as u128) as u64;
            }
        }
        let value = measurement.value().ok()?;
        Some(value)
    }

    pub fn record_host(
        &self,
        id: &str,
        workspace: &std::path::Path,
        report: crate::workspace_access::Report,
    ) {
        if let Some(session) = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(id)
        {
            if session.workspace == workspace {
                session
                    .access
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .host = Some(report);
            }
        }
    }

    pub fn access(
        &self,
        id: &str,
        workspace: &std::path::Path,
        sanitized: bool,
    ) -> Option<serde_json::Value> {
        let session = self.sessions.lock().ok()?.get(id)?.clone();
        if std::fs::canonicalize(&session.workspace).ok()?
            != std::fs::canonicalize(workspace).ok()?
        {
            return None;
        }
        let value = session.access.lock().ok()?.value(sanitized);
        Some(value)
    }

    /// Provider and requested permission mode for a session bound to this
    /// workspace. Diagnostics guidance must reflect the actual session, never
    /// a hardcoded provider or mode.
    pub fn session_context(
        &self,
        id: &str,
        workspace: &std::path::Path,
    ) -> Option<(Provider, bool)> {
        let session = self.sessions.lock().ok()?.get(id)?.clone();
        if std::fs::canonicalize(&session.workspace).ok()?
            != std::fs::canonicalize(workspace).ok()?
        {
            return None;
        }
        let requested = session.access.lock().ok()?.requested;
        Some((session.provider, requested))
    }

    pub fn stop_id(&self, id: &str) {
        let session = self.sessions.lock().ok().and_then(|s| s.get(id).cloned());
        if let Some(s) = session {
            s.stop();
        }
    }

    /// True when the session is registered and its provider process is not
    /// currently executing (e.g., finishing `bot_actions::apply` before
    /// `automation::finish`, or between `agent_new` and `agent_send`).
    pub fn session_finishing(&self, id: &str) -> bool {
        let session = self.sessions.lock().ok().and_then(|s| s.get(id).cloned());
        session.is_some_and(|s| {
            !*s.running
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        })
    }

    pub fn review_wait(&self, id: &str) -> (bool, u64) {
        let session = self
            .sessions
            .lock()
            .ok()
            .and_then(|sessions| sessions.get(id).cloned());
        let broker = session.and_then(|session| {
            session
                .interactions
                .lock()
                .ok()
                .and_then(|value| value.clone())
        });
        broker
            .map(|broker| (broker.waiting(), broker.waited_seconds()))
            .unwrap_or_default()
    }

    pub fn workspace_busy(&self, workspace: &str) -> bool {
        let workspace = std::fs::canonicalize(workspace).ok();
        let busy = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .any(|s| {
                *s.running
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    && std::fs::canonicalize(&s.workspace).ok() == workspace
            });
        busy || self
            .terminal_leases
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .any(|(_, path)| std::fs::canonicalize(path).ok() == workspace)
    }

    pub fn shutdown(&self) {
        if let Ok(mut sessions) = self.sessions.lock() {
            for (_, session) in sessions.drain() {
                session.stop();
            }
        }
    }
}
