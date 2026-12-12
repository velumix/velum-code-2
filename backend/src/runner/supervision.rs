use super::*;

/// Filename-safe fragment derived from a tab id.
pub(super) fn safe_fragment(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

pub(super) fn prompt_file(id: &str) -> std::path::PathBuf {
    std::env::temp_dir()
        .join(format!("velum-code-{}", safe_fragment(id)))
        .join("prompt.txt")
}

/// Each turn owns its staging file. Failed spawns and completed turns both
/// remove it, without racing a replacement turn or retaining prompt text.
pub(super) struct StagedPrompt(pub(super) std::path::PathBuf);
impl Drop for StagedPrompt {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        if let Some(dir) = self.0.parent() {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

pub(super) fn headless_permission_denied(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    text.contains("permission")
        && (text.contains("auto-denied")
            || text.contains("soft-denied")
            || (text.contains("headless") && text.contains("cannot prompt")))
}

pub(super) fn mark_permission_blocked(terminal: &mut Option<AgentEvent>, denied: bool) {
    if let Some(AgentEvent::TurnEnd { status, reason, .. }) = terminal {
        if denied && status != "cancelled" {
            *status = "blocked".into();
            *reason = Some("Antigravity blocked a tool because headless mode cannot ask for permission. On the desktop, choose Continue this conversation in terminal to answer native prompts. If needed, review /permissions or a scoped permissions.allow rule such as command(...) before retrying. Scheduled work is paused; partial output is not a completed task.".into());
        }
    }
}

/// Stop the current turn's process tree. Its supervisor observes the stop
/// even if a descendant has kept an output pipe open.
pub(super) fn kill_session(state: &State<AgentState>, id: &str) {
    let session = state
        .sessions
        .lock()
        .ok()
        .and_then(|sessions| sessions.get(id).cloned());
    if let Some(session) = session {
        session.stop();
    }
}

/// Kill a child and its whole process tree, then reap it. Tree kill matters
/// on Windows: `muse` usually resolves to a `.cmd` shim, so the direct child
/// is `cmd` with `powershell`/`muse-bin` grandchildren. Killing only `cmd`
/// orphans them; they keep stdout open, the reader never sees EOF, and the
/// turn never ends (bricking the tab until the orphan exits on its own).
#[cfg(windows)]
pub(crate) fn terminate_tree(pid: u32) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x08000000;
    // taskkill /T terminates descendants first. Hidden like the exec spawn
    // itself so stopping a turn never flashes a console.
    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Bound provider inactivity and allow a short drain after process exit or
/// a terminal event. These timers live only in the owning turn's supervisor.
pub const SILENCE_WARN_MS: u64 = 120_000;
pub const SILENCE_FAIL_MS: u64 = 600_000;
pub(super) const OUTPUT_DRAIN_MS: u64 = 2_000;
pub(super) const PROCESS_POLL_MS: u64 = 20;

#[derive(PartialEq, Eq, Debug)]
pub enum Silence {
    Active,
    Warn,
    Expired,
}

pub fn silence_state(silent_ms: u64) -> Silence {
    if silent_ms >= SILENCE_FAIL_MS {
        Silence::Expired
    } else if silent_ms >= SILENCE_WARN_MS {
        Silence::Warn
    } else {
        Silence::Active
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Supervision {
    Continue,
    Warn,
    Expired,
    Finish,
}

pub(super) struct Supervisor {
    last_output: std::time::Instant,
    settling: Option<std::time::Instant>,
    pub(super) warned: bool,
}

impl Supervisor {
    pub(super) fn new(started: std::time::Instant) -> Self {
        Self {
            last_output: started,
            settling: None,
            warned: false,
        }
    }

    pub(super) fn observe(
        &mut self,
        now: std::time::Instant,
        activity: bool,
        terminal: bool,
        child: child_process::Status,
        pipes_closed: bool,
    ) -> Supervision {
        if activity {
            self.last_output = now;
        }
        if child != child_process::Status::Running || terminal {
            let settling = *self.settling.get_or_insert(now);
            if (pipes_closed && child != child_process::Status::Running)
                || now.saturating_duration_since(settling).as_millis() >= OUTPUT_DRAIN_MS as u128
            {
                return Supervision::Finish;
            }
            return Supervision::Continue;
        }
        let silent_ms = now
            .saturating_duration_since(self.last_output)
            .as_millis()
            .min(u64::MAX as u128) as u64;
        match silence_state(silent_ms) {
            Silence::Expired => Supervision::Expired,
            Silence::Warn if !self.warned => {
                self.warned = true;
                Supervision::Warn
            }
            _ => Supervision::Continue,
        }
    }
}

pub(super) fn resolve_terminal(
    provider: Provider,
    terminal: Option<AgentEvent>,
    exit: Option<Option<i32>>,
    supervisor_failure: Option<String>,
    terminal_cleanup: bool,
    stderr: Option<String>,
) -> AgentEvent {
    let completed =
        matches!(&terminal, Some(AgentEvent::TurnEnd { status, .. }) if status == "completed");
    // A completion already read from this turn survives our own cleanup.
    // A user stop and an independently reported nonzero exit retain their
    // normal meaning.
    if (exit.is_none() || exit == Some(Some(0)))
        && ((terminal_cleanup && terminal.is_some()) || (completed && supervisor_failure.is_some()))
    {
        if let Some(event) = terminal {
            return event;
        }
    }
    if let Some(reason) = supervisor_failure {
        return AgentEvent::TurnEnd {
            status: "failed".into(),
            text: None,
            reason: Some(reason),
        };
    }
    if exit == Some(Some(0)) {
        if let Some(terminal) = terminal {
            return terminal;
        }
        return AgentEvent::TurnEnd {
            status: "failed".into(),
            text: None,
            reason: Some(format!("{} ended without a completion event. Open Terminal to check its sign-in and setup.", provider.label())),
        };
    }
    let (status, reason) = match exit {
        Some(code) => {
            let structured = match terminal {
                Some(AgentEvent::TurnEnd {
                    reason: Some(reason),
                    ..
                }) if !reason.is_empty() => Some(reason),
                _ => None,
            };
            (
                "failed",
                Some(structured.or(stderr).unwrap_or_else(|| {
                    format!("{} exited unexpectedly (code {code:?})", provider.label())
                })),
            )
        }
        None => ("cancelled", None),
    };
    AgentEvent::TurnEnd {
        status: status.into(),
        text: None,
        reason,
    }
}
