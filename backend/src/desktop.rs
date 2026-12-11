//! Notification policy and delivery. The native shell owns its window,
//! tray, and lifetime; the backend only decides when a finished turn
//! deserves a system notification and sends it.
use crate::AppHandle;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};

#[cfg(windows)]
#[path = "windows_notifications.rs"]
mod notifications;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub notifications_enabled: bool,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            notifications_enabled: true,
        }
    }
}

pub struct DesktopState {
    preferences: Mutex<Preferences>,
    last_error: Mutex<Option<String>>,
    notification_delivery: Mutex<()>,
    pub quitting: AtomicBool,
}

#[derive(serde::Serialize, Clone)]
pub struct DesktopStatus {
    notifications_enabled: bool,
    last_error: Option<String>,
}

fn status(state: &DesktopState) -> DesktopStatus {
    DesktopStatus {
        notifications_enabled: state
            .preferences
            .lock()
            .map(|p| p.notifications_enabled)
            .unwrap_or(false),
        last_error: state.last_error.lock().ok().and_then(|e| e.clone()),
    }
}

/// Native shells own their window, tray, and lifetime; the backend only
/// keeps notification preferences and delivery here.
pub fn setup(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    // Useful for isolated native integration runs; normal installations use
    // the standard per-user application configuration directory.
    let config_dir = crate::paths::config_dir_override().unwrap_or(app.path().app_config_dir()?);
    let preferences_path = config_dir.join("desktop.json");
    let preferences: Preferences = std::fs::read(&preferences_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    app.manage(DesktopState {
        preferences: Mutex::new(preferences),
        last_error: Mutex::new(None),
        notification_delivery: Mutex::new(()),
        quitting: AtomicBool::new(false),
    });
    Ok(())
}

pub fn shutdown(app: &AppHandle) {
    let Some(state) = app.try_state::<DesktopState>() else {
        return;
    };
    state.quitting.store(true, Ordering::SeqCst);
    #[cfg(windows)]
    {
        let _delivery = state.notification_delivery.lock().ok();
        // Notifications describe in-memory conversations. Explicit Quit ends
        // those conversations, so don't leave stale actions in Notification Center.
        let _ = notifications::clear();
    }
}

fn report_error(app: &AppHandle, error: String) {
    if let Some(state) = app.try_state::<DesktopState>() {
        if let Ok(mut current) = state.last_error.lock() {
            *current = Some(error);
        }
        let _ = app.emit("desktop-status", status(&state));
    }
}

pub(crate) fn should_notify(
    enabled: bool,
    quitting: bool,
    foreground: bool,
    outcome: &str,
) -> bool {
    enabled
        && !quitting
        && !foreground
        && matches!(
            outcome,
            "completed" | "failed" | "blocked" | "awaiting_review"
        )
}

pub fn notify_turn(app: &AppHandle, tab_id: &str, outcome: &str) {
    let Some(state) = app.try_state::<DesktopState>() else {
        return;
    };
    // The backend cannot see the native shell's focus. This matches the
    // old headless behavior (no WebView window meant never foreground):
    // finished turns notify; the shell may refine this later.
    let foreground = false;
    if !should_notify(
        status(&state).notifications_enabled,
        state.quitting.load(Ordering::SeqCst),
        foreground,
        outcome,
    ) {
        return;
    }
    let title = if outcome == "completed" {
        "Your response is ready"
    } else {
        "Velum Code needs your attention"
    };
    let body = if outcome == "completed" {
        "Open Velum Code to continue your conversation."
    } else if outcome == "awaiting_review" {
        "An agent is waiting for your response. Open its conversation, or Bots > Activity for a scheduled run."
    } else {
        "A task couldn't finish. Open the conversation to review the error."
    };
    // Keep prompts, output and directory paths off the lock screen.
    if let Err(error) = send_native(app, title, body, Some(tab_id)) {
        report_error(app, error);
    }
}

fn send_native(
    app: &AppHandle,
    title: &str,
    body: &str,
    tab_id: Option<&str>,
) -> Result<(), String> {
    let state = app.state::<DesktopState>();
    let _delivery = state
        .notification_delivery
        .lock()
        .map_err(|_| "Notification delivery is unavailable")?;
    // Serialize with shutdown so a finishing reader cannot leave a stale
    // notification behind after Quit clears Notification Center.
    if state.quitting.load(Ordering::SeqCst) {
        return Ok(());
    }
    #[cfg(windows)]
    {
        notifications::send(app, title, body, tab_id).map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    {
        let _ = (app, title, body, tab_id);
        Err("Native notifications are currently supported on Windows.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn notifications_only_report_background_completions_and_failures() {
        for outcome in ["completed", "failed"] {
            assert!(should_notify(true, false, false, outcome));
            assert!(!should_notify(false, false, false, outcome));
            assert!(!should_notify(true, true, false, outcome));
            assert!(!should_notify(true, false, true, outcome));
        }
        for outcome in ["cancelled", "running", "unknown"] {
            assert!(!should_notify(true, false, false, outcome));
        }
    }
    #[test]
    fn notification_preference_defaults_on_and_round_trips() {
        assert!(
            serde_json::from_str::<Preferences>("{}")
                .unwrap()
                .notifications_enabled
        );
        let encoded = serde_json::to_string(&Preferences {
            notifications_enabled: false,
        })
        .unwrap();
        assert!(
            !serde_json::from_str::<Preferences>(&encoded)
                .unwrap()
                .notifications_enabled
        );
    }
}
