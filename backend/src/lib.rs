mod app_context;
mod app_handle;
pub mod async_runtime;
mod automation;
mod bot_actions;
mod bots;
mod child_process;
mod claude_control;
mod codex_control;
mod context_pack;
mod desktop;
mod events;
mod github;
pub mod headless;
mod history;
mod interactions;
mod kanban;
mod lan;
mod memory;
mod memory_v2;
mod message_queue;
mod muse_msp;
mod muse_view;
mod opener;
mod paths;
mod plugin_catalog;
mod plugin_github;
mod plugins;
mod preferences;
mod provider_auth;
mod provider_control;
mod provider_events;
mod provider_models;
mod provider_progress;
mod provider_usage;
mod providers;
mod pty;
mod remote;
mod remote_auth;
mod runner;
mod secret;
mod session_log;
mod skill_catalog;
mod skill_github;
mod skills;
mod storage;
mod subq;
mod tailscale;
mod team;
mod terminal_links;
mod tool_bridge;
mod tool_control;
mod tunnel;
mod updates;
mod usb;
mod workspace_access;
mod workspace_tools;

pub use app_handle::{AppHandle, State};
use pty::PtyState;
use runner::AgentState;

/// Append one crash line, rotating the log once it grows past a megabyte.
fn append_crash_log(directory: &std::path::Path, line: &str) {
    let path = directory.join("crash.log");
    if std::fs::metadata(&path).is_ok_and(|metadata| metadata.len() > 1_048_576) {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        use std::io::Write;
        let _ = file.write_all(line.as_bytes());
    }
}

/// Keep panic evidence on disk instead of losing it with the process. The
/// default hook still runs, so the console output is unchanged.
fn install_panic_hook(config_dir: std::path::PathBuf) {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info
            .location()
            .map(|location| {
                format!(
                    "{}:{}:{}",
                    location.file(),
                    location.line(),
                    location.column()
                )
            })
            .unwrap_or_else(|| "unknown location".into());
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .map(|message| (*message).to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "non-string panic payload".into());
        let line = format!(
            "{} panic at {location}: {message}\n",
            chrono::Utc::now().to_rfc3339()
        );
        append_crash_log(&config_dir, &line);
        eprintln!("{line}");
        default(info);
    }));
}

/// Builds the whole backend around a fresh handle: core states first,
/// then each module's setup in startup order
/// (updates before automation, which waits on its startup gate).
pub fn build_backend() -> Result<AppHandle, Box<dyn std::error::Error>> {
    let app = AppHandle::new();
    app.manage(PtyState::default());
    app.manage(provider_auth::AuthState::default());
    app.manage(AgentState::default());
    app.manage(session_log::SessionLog::default());
    let config_dir = paths::config_dir_override().or_else(|| app.path().app_config_dir().ok());
    if let Some(config_dir) = config_dir {
        install_panic_hook(config_dir);
    }
    updates::setup(&app)?;
    memory::setup(&app);
    bots::setup(&app);
    plugins::setup(&app);
    plugin_catalog::setup(&app);
    skills::setup(&app);
    skill_catalog::setup(&app);
    kanban::setup(&app);
    history::setup(&app);
    team::setup(&app);
    automation::setup(&app);
    desktop::setup(&app)?;
    preferences::setup(&app)?;
    subq::setup(&app)?;
    tool_bridge::setup(&app)?;
    remote::setup(&app)?;
    github::setup(&app)?;
    Ok(app)
}

// The Windows updater exits directly after launching the installer. Its
// pre-exit cleanup must match a normal process shutdown.
fn shutdown(app: &AppHandle) {
    automation::shutdown(app);
    remote::shutdown(app);
    desktop::shutdown(app);
    app.state::<AgentState>().shutdown();
    history::shutdown(app);
    app.state::<PtyState>().shutdown();
    app.state::<provider_auth::AuthState>().shutdown();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crash_log_appends_and_rotates_after_a_megabyte() {
        let directory =
            std::env::temp_dir().join(format!("velum-crash-log-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&directory).unwrap();
        append_crash_log(&directory, "first panic\n");
        append_crash_log(&directory, "second panic\n");
        let path = directory.join("crash.log");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "first panic\nsecond panic\n"
        );
        std::fs::write(&path, vec![b'x'; 1_048_577]).unwrap();
        append_crash_log(&directory, "after rotation\n");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "after rotation\n");
        std::fs::remove_dir_all(directory).unwrap();
    }
}
