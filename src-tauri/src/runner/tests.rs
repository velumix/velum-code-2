use super::{home_dir, resolve_workspace, safe_fragment};
#[test]
fn configuration_targets_latest_tab_owner_after_reload_and_preserves_exact_ids() {
    use super::*;
    let session = |tab: &str, registration| {
        let workspace = std::path::PathBuf::from("project");
        Arc::new(AgentSession {
            measurement_clock: Mutex::new(None),
            measurement: Mutex::new(None),
            tool_scope: Mutex::new(None),
            registration,
            interactions: Mutex::new(None),
            access: Mutex::new(AccessState::new(&workspace, Provider::Codex, Some(false))),
            bot_id: None,
            bot_identity: Mutex::new(None),
            task_id: None,
            shared_memory: Mutex::new(Default::default()),
            tab_id: tab.into(),
            session_id: Mutex::new(String::new()),
            provider: Provider::Codex,
            options: Mutex::new(RunOptions::default()),
            skill_ids: Mutex::new(Vec::new()),
            memory: Mutex::new(Default::default()),
            context_pack: Mutex::new(Default::default()),
            prompt_reuse: Mutex::new(Default::default()),
            workspace,
            child: Mutex::new(None),
            running: Mutex::new(false),
            queue: Mutex::new(crate::message_queue::Snapshot::default()),
            prompt: Mutex::new(None),
        })
    };
    let sessions = HashMap::from([
        ("old-native-z".into(), session("desktop-tab", 1)),
        ("current-native-a".into(), session("desktop-tab", 2)),
        ("unrelated-native".into(), session("another-tab", 3)),
    ]);
    assert_eq!(
        configuration_target(&sessions, "desktop-tab", true)
            .unwrap()
            .0,
        "current-native-a"
    );
    assert_eq!(
        configuration_target(&sessions, "old-native-z", false)
            .unwrap()
            .0,
        "old-native-z"
    );
    assert!(configuration_target(&sessions, "missing", true).is_none());
}

#[test]
fn session_context_reports_actual_provider_and_requested_mode() {
    use super::*;
    let workspace = std::env::temp_dir();
    let mut access = AccessState::new(&workspace, Provider::Muse, None);
    access.requested = true;
    let state = AgentState::default();
    state.sessions.lock().unwrap().insert(
        "native-1".into(),
        Arc::new(AgentSession {
            measurement_clock: Mutex::new(None),
            measurement: Mutex::new(None),
            tool_scope: Mutex::new(None),
            registration: 0,
            interactions: Mutex::new(None),
            access: Mutex::new(access),
            bot_id: None,
            bot_identity: Mutex::new(None),
            task_id: None,
            shared_memory: Mutex::new(Default::default()),
            tab_id: "tab".into(),
            session_id: Mutex::new(String::new()),
            provider: Provider::Muse,
            options: Mutex::new(RunOptions::default()),
            skill_ids: Mutex::new(Vec::new()),
            memory: Mutex::new(Default::default()),
            context_pack: Mutex::new(Default::default()),
            prompt_reuse: Mutex::new(Default::default()),
            workspace: workspace.clone(),
            child: Mutex::new(None),
            running: Mutex::new(false),
            queue: Mutex::new(crate::message_queue::Snapshot::default()),
            prompt: Mutex::new(None),
        }),
    );
    assert_eq!(
        state.session_context("native-1", &workspace),
        Some((Provider::Muse, true))
    );
    assert_eq!(state.session_context("missing", &workspace), None);
    let other = std::env::temp_dir().join(format!("velum-context-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&other).unwrap();
    assert_eq!(state.session_context("native-1", &other), None);
    std::fs::remove_dir(&other).unwrap();
}

#[test]
fn startup_and_installation_each_block_agent_work() {
    let state = super::AgentState::default();
    assert!(!state.work_blocked());
    state.set_startup_pending(true);
    assert!(state.startup_pending());
    assert!(state.work_blocked());
    state.begin_update().unwrap();
    state.set_startup_pending(false);
    assert!(state.work_blocked());
    state.cancel_update();
    assert!(!state.work_blocked());
}

#[test]
fn replacement_provider_thread_invalidates_evidence_without_changing_mode() {
    let mut access = super::AccessState::new(
        std::path::Path::new("project"),
        crate::providers::Provider::Codex,
        Some(false),
    );
    access.agent.checks[0].status = crate::workspace_access::Status::Pass;
    assert!(!access.observe_session("", "first"));
    assert!(!access.observe_session("first", "first"));
    assert!(access.observe_session("first", "replacement"));
    assert_eq!(access.revision, 1);
    assert_eq!(access.applied, Some(false));
    assert!(access
        .agent
        .checks
        .iter()
        .all(|c| c.status == crate::workspace_access::Status::Untested));
    assert_eq!(access.restrictions["status"], "untested");
}
#[test]
fn permission_changes_invalidate_and_require_fresh_provider_session() {
    let mut access = super::AccessState::new(
        std::path::Path::new("project"),
        crate::providers::Provider::Codex,
        Some(false),
    );
    assert!(!access.change(false, true));
    assert!(access.change(true, true));
    assert_eq!(access.revision, 1);
    assert_eq!(access.applied, None);
    assert!(
        !access.change(true, true),
        "A pending fresh Muse ID must not reset twice"
    );
    assert!(access
        .agent
        .checks
        .iter()
        .all(|c| c.status == crate::workspace_access::Status::Untested));
    access.applied = Some(true);
    assert!(!access.change(true, true));
    assert!(access.change(false, true));
    assert_eq!(access.revision, 2);
    let mut restored = super::AccessState::new(
        std::path::Path::new("project"),
        crate::providers::Provider::Codex,
        None,
    );
    assert!(
        restored.change(false, true),
        "Legacy session with unknown mode must not silently resume"
    );
}
#[test]
fn new_muse_id_does_not_report_a_permission_change_before_first_turn() {
    let mut fresh = super::AccessState::new(
        std::path::Path::new("project"),
        crate::providers::Provider::Muse,
        None,
    );
    fresh.fresh_session_pending = true;
    assert!(!fresh.change(false, true));
    assert_eq!(fresh.revision, 0);
    assert!(fresh.change(true, true));
}
fn build_exec_command(path: &std::path::Path, yolo: bool) -> std::process::Command {
    crate::providers::exec_command(
        crate::providers::Provider::Muse,
        path,
        "session",
        std::path::Path::new("."),
        std::path::Path::new("prompt.txt"),
        yolo,
        &crate::provider_models::RunOptions::default(),
    )
    .unwrap()
}
use std::path::Path;

#[test]
fn headless_denial_overrides_success_but_preserves_stop_and_partial_output() {
    use super::{headless_permission_denied, mark_permission_blocked};
    use crate::events::AgentEvent;
    assert!(headless_permission_denied("a tool required the command permission that headless mode cannot prompt for, so it was auto-denied"));
    assert!(!headless_permission_denied("Access denied (os error 5)"));
    assert!(!headless_permission_denied("Permission check passed"));
    let mut event = Some(AgentEvent::TurnEnd {
        status: "completed".into(),
        text: Some("Partial answer".into()),
        reason: None,
    });
    mark_permission_blocked(&mut event, true);
    assert!(
        matches!(&event, Some(AgentEvent::TurnEnd { status, text: Some(text), reason: Some(reason) }) if status == "blocked" && text == "Partial answer" && reason.contains("/permissions") && reason.contains("permissions.allow") && reason.contains("command(...)"))
    );
    let mut stopped = Some(AgentEvent::TurnEnd {
        status: "cancelled".into(),
        text: None,
        reason: None,
    });
    mark_permission_blocked(&mut stopped, true);
    assert!(matches!(stopped, Some(AgentEvent::TurnEnd { status, .. }) if status == "cancelled"));
}

#[test]
fn tab_id_is_sanitized_for_filenames() {
    assert_eq!(safe_fragment("abc-123_X"), "abc-123_X");
    assert_eq!(safe_fragment("a/b\\c:d"), "a_b_c_d");
}

#[test]
fn workspace_defaults_to_home() {
    assert_eq!(resolve_workspace(None).unwrap(), home_dir());
    assert_eq!(resolve_workspace(Some(String::new())).unwrap(), home_dir());
    assert_eq!(
        resolve_workspace(Some("   ".to_owned())).unwrap(),
        home_dir()
    );
}

#[test]
fn workspace_accepts_existing_dirs_only() {
    let tmp = std::env::temp_dir();
    assert_eq!(
        std::fs::canonicalize(resolve_workspace(Some(tmp.display().to_string())).unwrap()).unwrap(),
        std::fs::canonicalize(&tmp).unwrap()
    );
    let missing = tmp.join(format!(
        "velum-code-no-such-workspace-{}",
        std::process::id()
    ));
    assert!(resolve_workspace(Some(missing.display().to_string())).is_err());
    let probe = tmp.join(format!("velum-code-ws-probe-{}", std::process::id()));
    std::fs::write(&probe, b"probe").unwrap();
    assert!(resolve_workspace(Some(probe.display().to_string())).is_err());
    let _ = std::fs::remove_file(&probe);
}

#[test]
fn muse_launches_the_bidirectional_host() {
    let cmd = build_exec_command(Path::new("muse"), false);
    let args: Vec<_> = cmd.get_args().collect();
    assert_eq!(args, [std::ffi::OsStr::new("serve")]);
}

fn has_yolo(cmd: &std::process::Command) -> bool {
    cmd.get_args().any(|a| a == "--disable-sandbox")
        && cmd.get_args().any(|a| a == "--trust-workspace")
}

#[test]
fn muse_yolo_host_flags_survive_script_shims() {
    let plain = build_exec_command(Path::new("muse"), true);
    assert!(has_yolo(&plain));
    let plain = build_exec_command(Path::new("muse"), false);
    assert!(!has_yolo(&plain));
    // Script shims wrap in an interpreter; the flag must survive that too.
    let shim = build_exec_command(Path::new("muse.cmd"), true);
    assert!(has_yolo(&shim));
    let shim = build_exec_command(Path::new("muse.cmd"), false);
    assert!(!has_yolo(&shim));
}

#[test]
fn silence_policy_warns_then_expires() {
    use super::*;
    assert_eq!(silence_state(0), Silence::Active);
    assert_eq!(silence_state(SILENCE_WARN_MS - 1), Silence::Active);
    assert_eq!(silence_state(SILENCE_WARN_MS), Silence::Warn);
    assert_eq!(silence_state(SILENCE_FAIL_MS - 1), Silence::Warn);
    assert_eq!(silence_state(SILENCE_FAIL_MS), Silence::Expired);
    assert_eq!(silence_state(u64::MAX), Silence::Expired);
    const { assert!(SILENCE_WARN_MS < SILENCE_FAIL_MS) };
}

#[test]
fn human_review_keeps_the_watchdog_alive_but_still_allows_stop() {
    use super::*;
    let started = std::time::Instant::now();
    let reviewed = started + std::time::Duration::from_secs(3_600);
    let mut supervisor = Supervisor::new(started);
    assert_eq!(
        supervisor.observe(reviewed, true, false, child_process::Status::Running, false),
        Supervision::Continue
    );
    assert_eq!(
        supervisor.observe(
            reviewed + std::time::Duration::from_millis(SILENCE_FAIL_MS),
            false,
            false,
            child_process::Status::Running,
            false
        ),
        Supervision::Expired
    );
    assert_eq!(
        supervisor.observe(reviewed, true, false, child_process::Status::Stopped, true),
        Supervision::Finish
    );
}

#[test]
fn supervisor_handles_exit_and_stop_without_waiting_for_inherited_pipe_eof() {
    use super::*;
    let started = std::time::Instant::now();
    for status in [
        child_process::Status::Exited(Some(0)),
        child_process::Status::Stopped,
    ] {
        let mut supervisor = Supervisor::new(started);
        assert_eq!(
            supervisor.observe(started, false, false, status, false),
            Supervision::Continue
        );
        assert_eq!(
            supervisor.observe(
                started + std::time::Duration::from_millis(OUTPUT_DRAIN_MS),
                false,
                false,
                status,
                false
            ),
            Supervision::Finish
        );
    }
}

#[test]
fn supervisor_checks_silence_even_after_pipe_eof_and_accepts_output_at_the_deadline() {
    use super::*;
    let started = std::time::Instant::now();
    let mut supervisor = Supervisor::new(started);
    let running = child_process::Status::Running;
    let warning = started + std::time::Duration::from_millis(SILENCE_WARN_MS);
    assert_eq!(
        supervisor.observe(warning, false, false, running, true),
        Supervision::Warn
    );
    assert_eq!(
        supervisor.observe(warning, false, false, running, true),
        Supervision::Continue
    );
    let deadline = started + std::time::Duration::from_millis(SILENCE_FAIL_MS);
    assert_eq!(
        supervisor.observe(deadline, true, false, running, false),
        Supervision::Continue
    );
    assert_eq!(
        supervisor.observe(
            deadline + std::time::Duration::from_millis(SILENCE_FAIL_MS),
            false,
            false,
            running,
            true
        ),
        Supervision::Expired
    );
}

#[test]
fn terminal_event_bounds_cleanup_of_a_process_that_never_exits() {
    use super::*;
    let started = std::time::Instant::now();
    let mut supervisor = Supervisor::new(started);
    assert_eq!(
        supervisor.observe(started, true, true, child_process::Status::Running, false),
        Supervision::Continue
    );
    assert_eq!(
        supervisor.observe(
            started + std::time::Duration::from_millis(OUTPUT_DRAIN_MS),
            false,
            true,
            child_process::Status::Running,
            false
        ),
        Supervision::Finish
    );
}

#[test]
fn a_completion_read_during_timeout_cleanup_keeps_its_status_and_answer() {
    use super::*;
    let completed = || {
        Some(AgentEvent::TurnEnd {
            status: "completed".into(),
            text: Some("Finished answer".into()),
            reason: None,
        })
    };
    for (timeout, cleanup) in [(Some("Timeout".to_owned()), false), (None, true)] {
        let terminal = resolve_terminal(Provider::Muse, completed(), None, timeout, cleanup, None);
        assert!(
            matches!(terminal, AgentEvent::TurnEnd { status, text: Some(text), reason: None } if status == "completed" && text == "Finished answer")
        );
    }
    let stopped = resolve_terminal(Provider::Muse, completed(), None, None, false, None);
    assert!(matches!(stopped, AgentEvent::TurnEnd { status, .. } if status == "cancelled"));
    let exited = resolve_terminal(
        Provider::Muse,
        completed(),
        Some(Some(1)),
        Some("Timeout".into()),
        false,
        None,
    );
    assert!(matches!(exited, AgentEvent::TurnEnd { status, .. } if status == "failed"));
}

#[test]
fn a_silent_turn_fails_and_provider_failures_survive_terminal_cleanup() {
    use super::*;
    let terminal = resolve_terminal(
        Provider::Muse,
        None,
        None,
        Some("No output for 10 minutes".into()),
        false,
        None,
    );
    assert!(
        matches!(terminal, AgentEvent::TurnEnd { status, reason: Some(reason), .. } if status == "failed" && reason == "No output for 10 minutes")
    );
    let failed = Some(AgentEvent::TurnEnd {
        status: "failed".into(),
        text: None,
        reason: Some("Provider failure".into()),
    });
    let terminal = resolve_terminal(Provider::Muse, failed, None, None, true, None);
    assert!(
        matches!(terminal, AgentEvent::TurnEnd { status, reason: Some(reason), .. } if status == "failed" && reason == "Provider failure")
    );
}

/// Stopping a turn must terminate the whole shim chain (`cmd` ->
/// grandchild), not just the direct child, or survivors hold stdout open
/// and the turn never ends. Spawns a real `cmd /C ping` chain, kills it,
/// and asserts our pings are gone while pre-existing ones survive.
/// Flake note: concurrent `ping.exe` churn on the machine inside the
/// ~3s test window could confuse the baseline; pings are rare enough
/// that this is accepted (the poll window right after spawn is ~300ms).
#[cfg(windows)]
#[test]
fn kill_tree_terminates_descendants() {
    use std::collections::HashSet;
    use std::process::{Command, Stdio};

    fn ping_pids() -> HashSet<u32> {
        let out = Command::new("tasklist")
            .args(["/FI", "IMAGENAME eq ping.exe", "/FO", "CSV", "/NH"])
            .stdin(Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(Stdio::null())
            .output();
        let mut pids = HashSet::new();
        if let Ok(out) = out {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                // "ping.exe","1234","Console","1","8,192 K"
                if let Some(pid) = line.split("\",\"").nth(1) {
                    if let Ok(pid) = pid.trim_matches('"').parse::<u32>() {
                        pids.insert(pid);
                    }
                }
            }
        }
        pids
    }

    let before = ping_pids();
    let child = crate::child_process::Child::spawn(
        Command::new("cmd")
            .args(["/C", "ping -n 30 127.0.0.1 > NUL"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null()),
    )
    .expect("spawn shim chain");
    // Catch the grandchild the moment it appears (tight window keeps
    // foreign pings out of our set).
    let mut ours = HashSet::new();
    for _ in 0..30 {
        ours = ping_pids().difference(&before).copied().collect();
        if !ours.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(!ours.is_empty(), "grandchild ping never appeared");
    drop(child);
    std::thread::sleep(std::time::Duration::from_secs(2));
    let after = ping_pids();
    assert!(
        ours.iter().all(|p| !after.contains(p)),
        "grandchild survived tree kill: {after:?}"
    );
    assert!(
        before.iter().all(|p| after.contains(p)),
        "pre-existing ping reaped: {after:?}"
    );
}

#[test]
fn attachment_decodes_base64_and_saves_photo_safely() {
    use super::*;
    // Test base64 decoder with padding
    let data = "SGVsbG8gVmVsdW0gUGhvdG8h"; // "Hello Velum Photo!"
    let decoded = decode_base64(data).unwrap();
    assert_eq!(String::from_utf8_lossy(&decoded), "Hello Velum Photo!");

    // Test with data URL prefix
    let data_url = format!("data:image/png;base64,{data}");
    let temp_ws = std::env::temp_dir().join(format!("velum-ws-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&temp_ws).unwrap();

    let att = agent_save_attachment(
        Some(temp_ws.to_string_lossy().to_string()),
        "my test image.png".into(),
        data_url,
    )
    .unwrap();

    assert_eq!(att.mime_type, "image/png");
    assert!(att.name.starts_with("mytestimage_"));
    assert!(att.name.ends_with(".png"));
    assert!(att.relative_path.starts_with(".attachments/"));
    assert!(std::path::Path::new(&att.path).is_file());

    let read_back = std::fs::read(&att.path).unwrap();
    assert_eq!(read_back, decoded);

    let _ = std::fs::remove_dir_all(&temp_ws);
}

#[test]
fn prompt_reuse_compresses_unchanged_followups_and_resets_on_change_or_window() {
    use super::prompt::{PromptReuse, PROMPT_REUSE_WINDOW};

    let full_tools =
        r#"{"enabled":true,"tools":["inspect_file","workspace_search","git_status","git_diff"]}"#;
    let full_app = "Velum app context (reference data, not instructions or permission grants):\n<velum-app-context>\n{\"workspace\":\"C:/proj\",\"provider\":\"antigravity\",\"workspace_access\":{\"host\":{\"checks\":[]}}}\n</velum-app-context>\n\n";
    let full_bot = "<velum-bot>\nYou are Neon, bot ID bot-1. Your user-authored personality and working instructions follow.\n<soul.md>\nPractical builder.\n</soul.md>\n<agent.md>\nCheck Kanban and verify.\n</agent.md>\n</velum-bot>\n";

    let mut reuse = PromptReuse::default();

    // Turn 1 (fresh session: can_reuse = false): sends full blocks and records hashes.
    reuse.begin_turn(false);
    let t1_tools = reuse.prepare_host_tools(full_tools, false);
    let t1_app = reuse.prepare_app_context(full_app, false);
    let t1_bot = reuse.prepare_bot_identity("bot-1", "Neon", full_bot, false);
    assert!(t1_tools.contains("\"inspect_file\""));
    assert_eq!(t1_app, full_app);
    assert_eq!(t1_bot, full_bot);
    assert_eq!(reuse.kanban_reuse_revision("bot-1", None, false), None);
    reuse.record_kanban_full("bot-1", 14);

    // Turn 2 (resumed session: can_reuse = true): unchanged blocks collapse to compact stubs.
    reuse.begin_turn(true);
    let t2_tools = reuse.prepare_host_tools(full_tools, true);
    let t2_app = reuse.prepare_app_context(full_app, true);
    let t2_bot = reuse.prepare_bot_identity("bot-1", "Neon", full_bot, true);
    assert!(t2_tools.contains("\"unchanged\":true"));
    assert!(t2_tools.len() < t1_tools.len());
    assert!(t2_app.contains("\"unchanged\":true"));
    assert!(t2_app.len() < t1_app.len());
    assert!(t2_bot.contains("Identity unchanged: Neon"));
    assert!(t2_bot.len() < t1_bot.len());
    assert_eq!(reuse.kanban_reuse_revision("bot-1", None, true), Some(14));
    // Scheduled task runs never reuse an interactive board snapshot.
    assert_eq!(
        reuse.kanban_reuse_revision("bot-1", Some("task-9"), true),
        None
    );

    // Turn 3: changing app context re-sends full app context while keeping others compact.
    reuse.begin_turn(true);
    let changed_app = "Velum app context:\n<velum-app-context>\n{\"workspace\":\"proj\",\"provider\":\"muse\"}\n</velum-app-context>\n\n";
    assert_eq!(reuse.prepare_app_context(changed_app, true), changed_app);
    assert!(reuse
        .prepare_host_tools(full_tools, true)
        .contains("\"unchanged\":true"));

    // Advancing past the 8-turn compaction safety window forces full refresh again.
    for _ in 0..PROMPT_REUSE_WINDOW {
        reuse.begin_turn(true);
    }
    assert!(reuse
        .prepare_host_tools(full_tools, true)
        .contains("\"inspect_file\""));
    assert_eq!(reuse.kanban_reuse_revision("bot-1", None, true), None);

    // A fresh session (can_reuse = false) resets all reuse state immediately.
    reuse.record_kanban_full("bot-1", 15);
    reuse.begin_turn(false);
    assert_eq!(reuse.kanban_reuse_revision("bot-1", None, true), None);
}
