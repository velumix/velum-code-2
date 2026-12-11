mod app_context;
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

use pty::PtyState;
use runner::AgentState;
use tauri::Manager;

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

fn context() -> tauri::Context<tauri::Wry> {
    let mut context = tauri::generate_context!();
    // Explicit native QA instances have their own configuration, WebView and
    // single-instance identity. They never forward to the user's live app.
    if std::env::var_os("VELUM_ISOLATED_TEST").is_some() {
        if let Some(directory) = paths::config_dir_override() {
            use sha2::Digest;
            let tag = format!(
                "{:x}",
                sha2::Sha256::digest(directory.to_string_lossy().as_bytes())
            );
            context.config_mut().identifier = format!("com.velumix.musecode.qa.{}", &tag[..20]);
            if let Some(window) = context.config_mut().app.windows.first_mut() {
                window.title = format!("Velum native QA {}", &tag[..8]);
            }
        }
    }
    context
}

/// The backend shared by the WebView app and headless native shells.
fn builder(headless: bool) -> tauri::Builder<tauri::Wry> {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            desktop::show(app, None)
        }))
        .plugin(tauri_plugin_opener::init())
        .manage(PtyState::default())
        .manage(provider_auth::AuthState::default())
        .manage(AgentState::default())
        .manage(session_log::SessionLog::default())
        .setup(move |app| {
            let config_dir =
                paths::config_dir_override().or_else(|| app.path().app_config_dir().ok());
            if let Some(config_dir) = config_dir {
                install_panic_hook(config_dir);
            }
            updates::setup(app.handle())?;
            memory::setup(app.handle());
            bots::setup(app.handle());
            plugins::setup(app.handle());
            plugin_catalog::setup(app.handle());
            skills::setup(app.handle());
            skill_catalog::setup(app.handle());
            kanban::setup(app.handle());
            history::setup(app.handle());
            team::setup(app.handle());
            automation::setup(app.handle());
            desktop::setup(app, !headless)?;
            preferences::setup(app)?;
            subq::setup(app.handle())?;
            tool_bridge::setup(app)?;
            remote::setup(app)?;
            github::setup(app.handle())?;
            Ok(())
        })
        .on_window_event(desktop::close_to_tray)
        .invoke_handler(tauri::generate_handler![
            preferences::preferences_load,
            preferences::preferences_save,
            tool_bridge::agent_tools_status,
            tool_bridge::agent_tools_configure,
            tool_bridge::agent_tools_disconnect,
            app_context::workspace_pick,
            app_context::workspace_check,
            app_context::git_state,
            app_context::git_file_diff,
            app_context::app_diagnostics,
            bots::bots_request,
            bots::bots_memory,
            bots::bots_open,
            automation::automation_request,
            memory::memory_request,
            kanban::kanban_request,
            memory::memory_open,
            plugins::plugins_list,
            plugin_catalog::plugins_catalog,
            plugins::plugins_preview,
            plugins::plugins_install,
            plugins::plugins_enable,
            plugins::plugins_remove,
            plugins::plugins_source,
            plugins::plugins_call,
            skills::skills_list,
            skill_catalog::skills_catalog,
            skills::skills_preview,
            skills::skills_install,
            skills::skills_enable,
            skills::skills_remove,
            skills::skills_content,
            skills::skills_save_local,
            skills::skills_search_github,
            history::history_forget,
            history::history_desktop_save,
            history::history_draft_save,
            history::history_desktop_load,
            pty::pty_spawn,
            pty::shell_spawn,
            providers::provider_status,
            subq::subq_key_status,
            subq::subq_key_save,
            subq::subq_key_clear,
            provider_models::provider_models,
            provider_models::provider_warmup,
            provider_models::provider_opencode_stats,
            runner::agent_configure,
            runner::agent_configure_skills,
            runner::agent_set_permissions,
            runner::agent_check_access,
            provider_auth::antigravity_login_start,
            provider_auth::antigravity_login_status,
            provider_auth::antigravity_login_submit,
            provider_auth::antigravity_login_cancel,
            provider_auth::claude_auth_status,
            provider_auth::claude_auth_logout,
            provider_auth::claude_login_start,
            provider_auth::claude_login_status,
            provider_auth::claude_login_cancel,
            pty::pty_write,
            pty::pty_resize,
            pty::pty_kill,
            pty::pty_close_continuation,
            terminal_links::terminal_resolve_paths,
            terminal_links::terminal_open_path,
            runner::agent_new,
            runner::agent_validate_workspace,
            runner::agent_send,
            runner::agent_save_attachment,
            runner::agent_queue,
            runner::agent_interactions,
            runner::agent_respond,
            runner::agent_stop,
            runner::agent_destroy,
            remote::remote_status,
            remote::remote_usb_devices,
            remote::remote_usb_connect,
            remote::remote_usb_pair_lan,
            remote::remote_usb_pair_anywhere,
            remote::remote_usb_disconnect,
            remote::remote_lan_check,
            remote::remote_lan_enable,
            remote::remote_lan_pair,
            remote::remote_tunnel_enable,
            remote::remote_tunnel_pair,
            remote::remote_check_tailscale,
            remote::remote_enable,
            remote::remote_pair,
            remote::remote_approve,
            remote::remote_cancel_pairing,
            remote::remote_revoke,
            desktop::desktop_status,
            desktop::desktop_set_notifications,
            desktop::desktop_test_notification,
            desktop::desktop_take_navigation,
            desktop::desktop_show,
            desktop::desktop_quit,
            updates::updates_status,
            updates::updates_startup,
            updates::updates_skip_startup,
            updates::updates_set_automatic,
            updates::updates_check,
            updates::updates_download,
            updates::updates_install,
            github::github_auth_status,
            github::github_save_pat,
            github::github_clear_pat,
            github::github_user_profile,
            github::github_repo_details,
            github::github_repo_pulls,
            github::github_repo_issues,
            github::github_create_issue
        ])
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    if std::env::args().any(|arg| arg == "--velum-tool-stdio") {
        if let Err(error) = tool_bridge::stdio() {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }
    let context = context();
    builder(false)
        .build(context)
        .expect("error while building tauri application")
        .run(|app, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                shutdown(app);
            }
        });
}

// The Windows updater exits directly after launching NSIS. Its before-exit
// hook must perform the same cleanup as a normal Tauri exit.
fn shutdown(app: &tauri::AppHandle) {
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
