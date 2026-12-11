use super::*;
fn workspace() -> PathBuf {
    let root = std::env::temp_dir().join(format!("velum access ' & {}", uuid::Uuid::new_v4()));
    fs::create_dir(&root).unwrap();
    root
}
fn agent(root: &Path) -> Probe {
    Probe::prepare(root, "Codex agent tools".into(), false, 1)
}
#[test]
fn agy_stderr_only_denial_attributes_the_pending_probe_without_overwriting_evidence() {
    let root = workspace();
    for output in ["", "pass", "Access is denied. UnauthorizedAccessException"] {
        let mut probe = agent(&root);
        let marker = probe.marker("directory_listing");
        let output = if output == "pass" {
            marker.clone()
        } else {
            output.into()
        };
        let command = format!("Get-ChildItem .; Write-Output '{marker}'");
        probe.observe_line(Provider::Antigravity,&json!({"event":"step_update","step_update":{"step_index":8,"step_type":"tool","tool_name":"run_command","state":"DONE","tool_info":{"parameters":{"CommandLine":command},"output":output}}}).to_string());
        probe.permission_denied();
        let check = &probe.report.checks[0];
        if output.is_empty() {
            assert_eq!(check.status, Status::Blocked);
            assert_eq!(check.error_code.as_deref(), Some("provider_policy"));
        } else if output == marker {
            assert_eq!(check.status, Status::Pass);
        } else {
            assert_eq!(check.error_code.as_deref(), Some("access_denied"));
        }
        assert!(probe.report.checks[1..]
            .iter()
            .all(|c| c.status == Status::Untested));
        probe.finish();
    }
    fs::remove_dir(root).unwrap();
}
#[test]
fn an_unrelated_later_command_denial_does_not_relabel_an_earlier_probe() {
    let root = workspace();
    let mut probe = agent(&root);
    let command = format!(
        "Get-ChildItem .; Write-Output '{}'",
        probe.marker("directory_listing")
    );
    for (index, command) in [(1, command), (2, "unrelated command".into())] {
        probe.observe_line(Provider::Antigravity,&json!({"event":"step_update","step_update":{"step_index":index,"step_type":"tool","tool_name":"run_command","state":"DONE","tool_info":{"parameters":{"CommandLine":command}}}}).to_string());
    }
    probe.permission_denied();
    assert_eq!(
        probe.report.checks[0].error_code.as_deref(),
        Some("missing_evidence")
    );
    probe.finish();
    fs::remove_dir(root).unwrap();
}
#[test]
fn muse_managed_shell_json_is_unwrapped_without_trusting_echoed_commands() {
    let root = workspace();
    let mut probe = agent(&root);
    for op in OPERATIONS {
        let marker = probe.marker(op);
        let result = json!({"chunk_id":"exec-1-1","command":format!("Write-Output '{marker}'"),"output":format!("{marker}\r\n"),"exit_code":0,"terminal_status":"completed"});
        probe.observe_line(
            Provider::Muse,
            &json!({"payload_type":"tool.result","payload":{"text":result.to_string()}})
                .to_string(),
        );
    }
    assert!(probe.report.checks.iter().all(|c| c.status == Status::Pass));
    let marker = probe.marker("directory_listing");
    let result = json!({"command":format!("Write-Output '{marker}'"),"output":"Access is denied. UnauthorizedAccessException","exit_code":0});
    probe.observe_line(
        Provider::Muse,
        &json!({"payload_type":"tool.result","payload":{"text":result.to_string()}}).to_string(),
    );
    assert_eq!(probe.report.checks[0].status, Status::Fail);
    assert_eq!(
        probe.report.checks[0].error_code.as_deref(),
        Some("access_denied")
    );
    assert_eq!(probe.report.checks[0].exit_code, Some(0));
    let result = json!({"command":format!("Write-Output '{marker}'"),"output":"","exit_code":0});
    probe.observe_line(
        Provider::Muse,
        &json!({"payload_type":"tool.result","payload":{"text":result.to_string()}}).to_string(),
    );
    assert_eq!(probe.report.checks[0].status, Status::Fail);
    assert_eq!(
        probe.report.checks[0].error_code.as_deref(),
        Some("missing_evidence")
    );
    probe.finish();
    fs::remove_dir(root).unwrap();
}
#[test]
fn blocked_provider_operations_are_attributed_without_executing_dependents() {
    let root = workspace();
    let mut probe = agent(&root);
    let command = format!(
        "Get-ChildItem .; Write-Output '{}'",
        probe.marker("directory_listing")
    );
    probe.observe_line(Provider::Antigravity, &json!({"event":"step_update","step_update":{"step_type":"tool","state":"ERROR","tool_info":{"parameters":{"CommandLine":command},"error":{"message":"permission check failed: user denied permission to run command"}}}}).to_string());
    assert_eq!(probe.report.checks[0].status, Status::Blocked);
    assert_eq!(
        probe.report.checks[0].error_code.as_deref(),
        Some("provider_policy")
    );
    assert!(probe.report.checks[1..]
        .iter()
        .all(|c| c.status == Status::Untested));
    let result = json!({"command":format!("Write-Output 'VELUM_ACCESS_{}_file_creation_BEGIN'; create probe", probe.id),"output":"rejected: blocked by policy","exit_code":null});
    probe.observe_line(
        Provider::Muse,
        &json!({"payload_type":"tool.result","payload":{"text":result.to_string()}}).to_string(),
    );
    assert_eq!(probe.report.checks[2].status, Status::Blocked);
    assert!(probe.report.checks[3..]
        .iter()
        .all(|c| c.status == Status::Untested));
    let report = probe.finish();
    assert_eq!(report.host_cleanup.unwrap().status, Status::Pass);
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    fs::remove_dir(root).unwrap();
}
#[test]
fn muse_edit_payload_does_not_count_as_read_back_evidence() {
    let root = workspace();
    let mut probe = agent(&root);
    let command = format!("Write-Output 'VELUM_ACCESS_{}_file_editing_BEGIN'; Set-Content probe.txt '{}'; Write-Output '{}'", probe.id, probe.marker("read_back"), probe.marker("file_editing"));
    let result = json!({"command":command,"output":probe.marker("file_editing"),"exit_code":0});
    probe.observe_line(
        Provider::Muse,
        &json!({"payload_type":"tool.result","payload":{"text":result.to_string()}}).to_string(),
    );
    assert_eq!(probe.report.checks[3].status, Status::Pass);
    assert_eq!(probe.report.checks[4].status, Status::Untested);
    probe.finish();
    fs::remove_dir(root).unwrap();
}
#[test]
fn write_probe_tests_selected_directory_not_host_created_child() {
    let root = workspace();
    let mut probe = agent(&root);
    assert_eq!(probe.target.parent(), Some(root.as_path()));
    assert!(!probe.target.exists());
    assert!(probe.known.exists());
    assert_ne!(probe.target.parent(), probe.known.parent());
    let report = sanitized(&probe.report);
    assert_eq!(
        report["checks"][2]["path"],
        format!("<selected-project>/.velum-access-{}.probe.txt", probe.id)
    );
    probe.finish();
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    fs::remove_dir(root).unwrap();
}
#[cfg(windows)]
#[test]
fn profile_root_requires_a_project_only_for_standard_codex() {
    let home = crate::pty::home_dir();
    for path in [home.clone(), home.join("."), home.join(".codex/..")] {
        assert!(project_required(&path, Provider::Codex, false));
        assert!(!project_required(&path, Provider::Codex, true));
        assert!(!project_required(&path, Provider::Muse, false));
        assert!(!project_required(&path, Provider::Muse, true));
        assert!(!project_required(&path, Provider::Antigravity, false));
        assert!(!project_required(&path, Provider::Antigravity, true));
    }
    let root = workspace();
    for provider in [Provider::Muse, Provider::Codex, Provider::Antigravity] {
        assert!(!project_required(&root, provider, false));
        assert!(!project_required(&root, provider, true));
    }
    fs::remove_dir(root).unwrap();
}
#[test]
fn filesystem_denial_and_policy_rejection_are_distinct() {
    assert_eq!(
        failure("rejected: blocked by policy").unwrap().0,
        Status::Blocked
    );
    let (status, _, code) =
        failure("New-Item : Access to the path is denied. UnauthorizedAccessException").unwrap();
    assert_eq!(status, Status::Fail);
    assert_eq!(code, "access_denied");
}
#[test]
fn host_pass_never_establishes_agent_pass() {
    let root = workspace();
    let host = host_probe(&root, true);
    assert!(host.checks.iter().all(|c| c.status == Status::Pass));
    let mut probe = agent(&root);
    let command = format!("Write-Output '{}'", probe.marker("directory_listing"));
    probe.output(
        "Access is denied. UnauthorizedAccessException",
        &command,
        Some(0),
    );
    assert_eq!(probe.report.checks[0].status, Status::Fail);
    assert!(probe.report.checks[1..]
        .iter()
        .all(|c| c.status == Status::Untested));
    assert_eq!(host.checks[0].status, Status::Pass);
    probe.finish();
    fs::remove_dir(root).unwrap();
}
#[test]
fn powershell_errors_override_success_marker_and_exit_zero() {
    let root = workspace();
    let mut probe = agent(&root);
    let output = format!(
        "CategoryInfo : PermissionDenied\nFullyQualifiedErrorId : UnauthorizedAccessException\n{}",
        probe.marker("directory_listing")
    );
    probe.output(&output, "", Some(0));
    assert_eq!(probe.report.checks[0].status, Status::Fail);
    assert_eq!(probe.report.checks[0].exit_code, Some(0));
    probe.finish();
    fs::remove_dir(root).unwrap();
}
#[test]
fn native_command_stderr_is_not_a_powershell_failure() {
    // Shape PowerShell produces for `cargo check 2>&1`: cargo's progress goes
    // to stderr, PowerShell wraps it, and the native exit code stays 0.
    let text = "cargo :    Compiling velum-code v0.7.64\n\
                At line:1 char:1\n\
                + cargo check 2>&1\n\
                + ~~~~~~~~~~~~~~~\n\
                    + CategoryInfo          : NotSpecified: (   Compiling velum-code v0.7.64:String) [], RemoteException\n\
                    + FullyQualifiedErrorId : NativeCommandError";
    assert!(!powershell_error(text));
    assert_eq!(failure(text), None);
}

#[test]
fn native_wrapper_does_not_mask_a_real_powershell_error() {
    let native =
        "    + CategoryInfo          : NotSpecified: (progress:String) [], RemoteException\n\
                  + FullyQualifiedErrorId : NativeCommandError";
    let real = "    + CategoryInfo          : PermissionDenied: (C:\\secret) [Get-ChildItem], UnauthorizedAccessException\n\
                + FullyQualifiedErrorId : UnauthorizedAccessException";
    let text = format!("{native}\n{real}");
    assert!(powershell_error(&text));
    assert!(failure(&text).is_some());
}

#[cfg(windows)]
#[test]
fn real_powershell_nonterminating_error_exits_zero() {
    use std::os::windows::process::CommandExt;
    let root = workspace();
    let missing = root.join("missing");
    let output = std::process::Command::new("powershell.exe")
        .creation_flags(0x08000000)
        .args([
            "-NoProfile",
            "-Command",
            &format!(
                "Get-ChildItem -LiteralPath {}; Write-Output 'continued'",
                Probe::quote(&missing)
            ),
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(failure(&String::from_utf8_lossy(&output.stderr)).is_some());
    fs::remove_dir(root).unwrap();
}
#[test]
fn blocked_writes_are_not_success_and_cleanup_is_separate() {
    let root = workspace();
    let mut probe = agent(&root);
    probe.observe_error(&format!(
        "{} rejected: blocked by policy; token=PRIVATE",
        probe.marker("file_creation")
    ));
    let report = probe.finish();
    assert_eq!(report.checks[2].status, Status::Blocked);
    assert_eq!(report.checks[3].status, Status::Untested);
    assert_eq!(report.checks[5].status, Status::Untested);
    assert_eq!(report.host_cleanup.unwrap().status, Status::Pass);
    assert!(!sanitized(&probe.report).to_string().contains("PRIVATE"));
    fs::remove_dir(root).unwrap();
}
#[test]
fn claims_echoed_commands_and_wrong_nonce_do_not_pass() {
    let root = workspace();
    let mut probe = agent(&root);
    let marker = probe.marker("directory_listing");
    probe.observe_line(
        Provider::Codex,
        &json!({"type":"item.completed","item":{"type":"agent_message","text":marker}}).to_string(),
    );
    probe.observe_line(
        Provider::Codex,
        &json!({"type":"item.started","item":{"type":"command_execution","command":marker}})
            .to_string(),
    );
    assert_eq!(probe.report.checks[0].status, Status::Untested);
    probe.output("VELUM_ACCESS_other_directory_listing_PASS", "", Some(0));
    assert_eq!(probe.report.checks[0].status, Status::Untested);
    probe.finish();
    fs::remove_dir(root).unwrap();
}
#[test]
fn probe_cleanup_on_abort_preserves_existing_files() {
    let root = workspace();
    let existing = root.join("user.txt");
    fs::write(&existing, "PRIVATE").unwrap();
    let target;
    {
        let probe = agent(&root);
        target = probe.target.clone();
        fs::write(&target, "probe").unwrap();
    }
    assert!(!target.exists());
    assert_eq!(fs::read_to_string(&existing).unwrap(), "PRIVATE");
    assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
    fs::remove_file(existing).unwrap();
    fs::remove_dir(root).unwrap();
}
#[test]
fn cleanup_failure_is_reported_without_recursive_deletion() {
    let root = workspace();
    let mut probe = agent(&root);
    let unexpected = probe.root.join("unowned.txt");
    fs::write(&unexpected, "user data").unwrap();
    let report = probe.finish();
    assert_eq!(report.host_cleanup.unwrap().status, Status::Fail);
    assert!(unexpected.exists());
    fs::remove_file(unexpected).unwrap();
    drop(probe);
    fs::remove_dir(root).unwrap();
}
#[test]
fn failed_patch_without_error_does_not_invent_permission_or_policy_denial() {
    let root = workspace();
    let mut probe = agent(&root);
    let event = json!({"type":"item.completed","item":{"type":"file_change","changes":[{"path":probe.target,"kind":"add"}],"status":"failed"}});
    probe.observe_line(Provider::Codex, &event.to_string());
    assert_eq!(probe.report.checks[2].status, Status::Fail);
    assert_eq!(
        probe.report.checks[2].error_code.as_deref(),
        Some("tool_failure")
    );
    assert!(probe.report.checks[3..]
        .iter()
        .all(|c| c.status == Status::Untested));
    probe.finish();
    fs::remove_dir(root).unwrap();
}
#[test]
fn successful_file_change_and_readback_are_distinct_evidence() {
    let root = workspace();
    let mut probe = agent(&root);
    let event = json!({"type":"item.completed","item":{"type":"file_change","changes":[{"path":probe.target,"kind":"add"}],"status":"completed"}});
    probe.observe_line(Provider::Codex, &event.to_string());
    assert_eq!(probe.report.checks[2].status, Status::Pass);
    assert_eq!(probe.report.checks[4].status, Status::Untested);
    let read = probe.marker("read_back");
    probe.output(&read, "", Some(0));
    assert_eq!(probe.report.checks[4].status, Status::Pass);
    probe.report.invalidate(2, true);
    assert!(probe
        .report
        .checks
        .iter()
        .all(|c| c.status == Status::Untested && c.checked_at.is_none()));
    assert!(probe
        .report
        .checks
        .iter()
        .all(|c| !c.detail.contains("Run checks again")
            && c.detail.contains("only an explicit Test agent access turn")));
    assert_eq!(probe.report.permission_mode, "yolo");
    probe.finish();
    fs::remove_dir(root).unwrap();
}
#[test]
fn report_export_omits_paths_and_commands() {
    let root = workspace();
    let mut probe = agent(&root);
    probe.observe_error(&format!(
        "{} rejected token=SECRET",
        probe.marker("cleanup")
    ));
    let report = probe.finish();
    let text = sanitized(&report).to_string();
    assert!(!text.contains(&root.display().to_string()));
    assert!(text.contains(&format!(".velum-access-{}", probe.id)));
    assert!(!text.contains("SECRET"));
    assert!(text.contains("<selected-project>"));
    assert!(probe.prompt(Provider::Codex).contains("'' &"));
    fs::remove_dir(root).unwrap();
}
#[test]
fn tagged_failure_does_not_mark_an_embedded_readback_marker_as_executed() {
    let root = workspace();
    let mut probe = agent(&root);
    probe.observe_error(&format!(
        "VELUM_ACCESS_{}_file_editing_BEGIN {} rejected: blocked by policy",
        probe.id,
        probe.marker("read_back")
    ));
    assert_eq!(probe.report.checks[3].status, Status::Blocked);
    assert_eq!(probe.report.checks[4].status, Status::Untested);
    probe.finish();
    fs::remove_dir(root).unwrap();
}
#[cfg(windows)]
#[test]
fn generated_readback_rejects_extra_bytes_even_when_marker_is_present() {
    use std::os::windows::process::CommandExt;
    let root = workspace();
    let mut probe = agent(&root);
    fs::write(
        &probe.target,
        format!("{}\nUNEXPECTED", probe.marker("read_back")),
    )
    .unwrap();
    let prompt = probe.prompt(Provider::Codex);
    let command = prompt
        .lines()
        .find(|l| l.starts_with("5."))
        .unwrap()
        .split_once(": ")
        .unwrap()
        .1;
    let result = std::process::Command::new("powershell.exe")
        .creation_flags(0x08000000)
        .args(["-NoProfile", "-Command", command])
        .output()
        .unwrap();
    probe.output(
        &format!(
            "{}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        ),
        command,
        result.status.code().map(i64::from),
    );
    assert_eq!(probe.report.checks[4].status, Status::Fail);
    probe.finish();
    fs::remove_dir(root).unwrap();
}
#[cfg(windows)]
#[test]
fn generated_shell_operations_use_literal_paths_and_clean_their_probe() {
    use std::os::windows::process::CommandExt;
    for provider in [Provider::Muse, Provider::Antigravity] {
        let root = workspace();
        let mut probe = agent(&root);
        let prompt = probe.prompt(provider);
        for line in prompt
            .lines()
            .filter(|line| line.starts_with(|c: char| c.is_ascii_digit()))
        {
            let command = line.split_once(": ").unwrap().1;
            let result = std::process::Command::new("powershell.exe")
                .creation_flags(0x08000000)
                .args(["-NoProfile", "-Command", command])
                .output()
                .unwrap();
            let output = format!(
                "{}{}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
            let event = if provider == Provider::Muse {
                json!({"payload_type":"tool.result","payload":{"text":output}})
            } else {
                json!({"event":"step_update","step_update":{"step_type":"tool","state":"DONE","tool_info":{"output":output,"exit_code":result.status.code()}}})
            };
            probe.observe_line(provider, &event.to_string());
        }
        assert!(
            probe.report.checks.iter().all(|c| c.status == Status::Pass),
            "{:?}",
            probe.report.checks
        );
        probe.finish();
        fs::remove_dir(root).unwrap();
    }
}
