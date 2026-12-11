use super::*;

pub(crate) fn same_workspace(a: &std::path::Path, b: &std::path::Path) -> bool {
    matches!(
        (std::fs::canonicalize(a), std::fs::canonicalize(b)),
        (Ok(left), Ok(right)) if left == right
    )
}

impl AgentState {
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
        for session in sessions.values() {
            let queue = session
                .queue
                .lock()
                .map_err(|_| "Message queue unavailable.")?;
            let running = *session
                .running
                .lock()
                .map_err(|_| "Agent state unavailable.")?;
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
            if same_workspace(&session.workspace, workspace) {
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
        let Ok(workspace) = std::fs::canonicalize(workspace) else {
            return false;
        };
        self.sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .any(|s| {
                *s.running
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    && std::fs::canonicalize(&s.workspace)
                        .is_ok_and(|other| other == workspace)
            })
    }

    /// True while any session for this bot is mid-turn (any workspace), so
    /// Team Room wake-ups never stack a second turn onto a working bot.
    pub fn bot_busy(&self, bot_id: &str) -> bool {
        self.sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .any(|s| {
                s.bot_id.as_deref() == Some(bot_id)
                    && *s
                        .running
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
            })
    }

    pub fn shutdown(&self) {
        if let Ok(mut sessions) = self.sessions.lock() {
            for (_, session) in sessions.drain() {
                session.stop();
            }
        }
    }
}
