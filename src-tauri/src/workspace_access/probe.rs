use super::*;

/// Own a fresh fixture directory and a unique target directly in the workspace.
/// A host-created subdirectory may have different sandbox ACLs from its parent;
/// putting the write target inside it would not test workspace-root creation.
/// Never recurse on cleanup or follow a replacement symlink.
pub struct Probe {
    pub report: Report,
    pub id: String,
    pub(super) root: PathBuf,
    workspace: PathBuf,
    pub(super) known: PathBuf,
    pub(super) target: PathBuf,
    pub(super) owned: bool,
    agy_last_probe: Option<(u64, Vec<usize>)>,
    claude_commands: HashMap<String, String>,
}
impl Probe {
    pub fn prepare(workspace: &Path, environment: String, yolo: bool, revision: u64) -> Self {
        let id = uuid::Uuid::new_v4().to_string();
        let root = workspace.join(format!(".velum-access-{id}"));
        let known = root.join("known.txt");
        let target = workspace.join(format!(".velum-access-{id}.probe.txt"));
        let report = Report::untested(workspace, environment, yolo, revision);
        let mut probe = Self {
            report,
            id,
            root,
            workspace: workspace.into(),
            known,
            target,
            owned: false,
            agy_last_probe: None,
            claude_commands: HashMap::new(),
        };
        for c in &mut probe.report.checks {
            c.path = match c.operation.as_str() {
                "directory_listing" => &probe.workspace,
                "known_file_read" => &probe.known,
                _ => &probe.target,
            }
            .display()
            .to_string();
        }
        match fs::create_dir(&probe.root) {
            Ok(()) => {
                probe.owned = true;
                if exclusive(&probe.known, probe.marker("known_file_read").as_bytes()).is_err() {
                    probe.report.checks[1].detail =
                        "Host could not seed the known probe file; agent read remains untested."
                            .into();
                }
            }
            Err(_) => {
                for check in &mut probe.report.checks[1..] {
                    check.detail = "Host could not prepare an exclusive probe directory. Agent access is untested.".into();
                }
            }
        }
        probe
    }
    pub(super) fn marker(&self, op: &str) -> String {
        format!("VELUM_ACCESS_{}_{op}_PASS", self.id)
    }
    pub(super) fn quote(path: &Path) -> String {
        format!("'{}'", path.display().to_string().replace('\'', "''"))
    }
    pub fn prompt(&self, provider: Provider) -> String {
        let workspace = Self::quote(&self.workspace);
        let known = Self::quote(&self.known);
        let target = Self::quote(&self.target);
        let marker = self.marker("directory_listing");
        let cleanup = self.marker("cleanup");
        let relative = format!(".velum-access-{}.probe.txt", self.id);
        let verified_read = |path: &str, op: &str, newline: bool| {
            let marker = self.marker(op);
            let expected = if newline {
                format!("\"{marker}`n\"")
            } else {
                format!("'{marker}'")
            };
            format!("if ([System.IO.File]::ReadAllText({path}) -cne {expected}) {{ throw 'ProbeContentMismatch' }}; Write-Output '{marker}'")
        };
        let mut prompt = format!("Run this Velum workspace access check through your actual tools, under the CURRENT permission policy. Do not escalate, change permissions, inspect other files, load skills, or use external connections. Do not treat host preparation or your final answer as proof of access. Execute each operation separately. Do not combine writes, reads or cleanup in one shell command. Continue independent checks after failures. Report policy denials honestly. Do not manufacture marker output.\n1. Directory listing, PowerShell: Get-ChildItem -LiteralPath {workspace} -Force -ErrorAction Stop | Measure-Object | Out-Null; Write-Output '{marker}'\n");
        if !self.owned {
            prompt.push_str("The host could not reserve a fresh probe directory. Run ONLY directory listing; all other checks are untested.\n");
            return prompt;
        }
        if provider != Provider::Codex {
            // Providers without structured patch events use one filesystem
            // operation per shell call and emit evidence only after completion.
            let command = |op: &str, body: String| {
                format!("Write-Output 'VELUM_ACCESS_{}_{op}_BEGIN'; $ErrorActionPreference='Stop'; {body}", self.id)
            };
            let read = command(
                "known_file_read",
                verified_read(&known, "known_file_read", false),
            );
            let create = command("file_creation", format!("$f=[System.IO.File]::Open({target},[System.IO.FileMode]::CreateNew,[System.IO.FileAccess]::Write); try {{ $b=[System.Text.Encoding]::UTF8.GetBytes('{}'); $f.Write($b,0,$b.Length); $f.Flush() }} finally {{ $f.Dispose() }}; Write-Output '{}'", self.marker("file_creation"), self.marker("file_creation")));
            let edit = command("file_editing", format!("$f=[System.IO.File]::Open({target},[System.IO.FileMode]::Open,[System.IO.FileAccess]::Write); try {{ $f.SetLength(0); $b=[System.Text.Encoding]::UTF8.GetBytes('{}'); $f.Write($b,0,$b.Length); $f.Flush() }} finally {{ $f.Dispose() }}; Write-Output '{}'", self.marker("read_back"), self.marker("file_editing")));
            let read_back = command("read_back", verified_read(&target, "read_back", false));
            let cleanup = command("cleanup", format!("Remove-Item -LiteralPath {target} -ErrorAction Stop; if (Test-Path -LiteralPath {target} -ErrorAction Stop) {{ throw 'ProbeStillExists' }}; Write-Output '{}'", self.marker("cleanup")));
            prompt.push_str(&format!("Execute these PowerShell commands in separate tool calls, exactly as supplied. Keep markers in actual tool output.\n2. Known-file read: {read}\n3. Exclusive creation: {create}\n4. Editing (only if creation succeeded): {edit}\n5. Read-back: {read_back}\n6. Cleanup (always attempt if creation succeeded): {cleanup}\nThe host removes its known.txt and the empty probe directory separately. Do not touch other paths. Do not request escalation.\n"));
            return prompt;
        }
        prompt.push_str(&format!("2. Known-file read, PowerShell: {}\n3. Use your native file-editing tool (Codex: apply_patch) to CREATE the new relative file {relative} directly in the selected workspace, containing exactly {} and one LF newline. Refuse creation if it exists. Do not move this probe into a subdirectory: that would test different access.\n4. In a SEPARATE file-editing call, EDIT only that newly created file: replace the creation marker with {} and one LF newline. If creation failed, leave editing, read-back and cleanup untested.\n5. Verify exact read-back in a SEPARATE PowerShell call: {}\n6. Always attempt cleanup if creation succeeded: use a separate file-editing call to DELETE only {relative}. Then a separate PowerShell call: if (Test-Path -LiteralPath {target} -ErrorAction Stop) {{ throw 'ProbeStillExists' }}; Write-Output '{cleanup}'\nThe host will clean its seeded known.txt and empty probe directory separately. Touch no existing user files. Do not delete any other paths. Finish with a brief factual summary.\n", verified_read(&known, "known_file_read", false), self.marker("file_creation"), self.marker("read_back"), verified_read(&target, "read_back", true)));
        prompt
    }
    pub fn observe_line(&mut self, provider: Provider, line: &str) {
        let Ok(mut value) = serde_json::from_str::<Value>(line) else {
            return;
        };
        if provider == Provider::Codex && value["method"] == "item/completed" {
            let mut item = crate::codex_control::normalize_item(&value["params"]["item"]);
            if let Some(changes) = item["changes"].as_array_mut() {
                for change in changes {
                    if let Some(kind) = change["kind"]["type"].as_str().map(str::to_owned) {
                        change["kind"] = Value::String(kind);
                    }
                }
            }
            value = serde_json::json!({"type":"item.completed","item":item});
        }
        match provider {
            Provider::Codex if value["type"] == "item.completed" => {
                let item = &value["item"];
                if item["type"] == "command_execution" {
                    self.output(
                        item["aggregated_output"].as_str().unwrap_or(""),
                        item["command"].as_str().unwrap_or(""),
                        item["exit_code"].as_i64(),
                    );
                } else if item["type"] == "file_change" {
                    if let Some(changes) = item["changes"].as_array() {
                        for change in changes {
                            let path = PathBuf::from(change["path"].as_str().unwrap_or(""));
                            let absolute = if path.is_absolute() {
                                path
                            } else {
                                self.workspace.join(path)
                            };
                            if absolute != self.target {
                                continue;
                            }
                            let op = match change["kind"].as_str() {
                                Some("add") => "file_creation",
                                Some("update") => "file_editing",
                                Some("delete") => "cleanup",
                                _ => continue,
                            };
                            if item["status"] == "completed" {
                                if op != "cleanup" {
                                    self.report.record(op, Status::Pass, "Provider file-editing tool completed this change to the unique probe.", None, None);
                                } // Cleanup also requires an agent absence check.
                            } else {
                                let error = item["error"].to_string();
                                let (status, detail, code) = failure(&error).unwrap_or((
                                    Status::Fail,
                                    "Provider file-editing tool failed. Its event supplied no recognized filesystem or policy error; the cause is unclassified.",
                                    "tool_failure",
                                ));
                                self.report
                                    .record(op, status, detail, Some(code.into()), None);
                            }
                        }
                    }
                }
            }
            Provider::Muse
                if value["payload_type"] == "tool.result"
                    || (value["method"] == "item/completed"
                        && value["params"]["item"]["kind"] == "toolCall") =>
            {
                let text = if value["method"] == "item/completed" {
                    value["params"]["item"]["visibleOutput"]
                        .as_str()
                        .unwrap_or("")
                } else {
                    value["payload"]["text"].as_str().unwrap_or("")
                };
                // Muse's managed PowerShell tool wraps actual output in JSON.
                // An echoed command is never execution evidence.
                if let Ok(result) = serde_json::from_str::<Value>(text) {
                    if let Some(output) = result["output"].as_str() {
                        self.output(
                            output,
                            result["command"].as_str().unwrap_or(""),
                            result["exit_code"].as_i64(),
                        );
                    }
                } else {
                    self.output(text, "", None);
                }
            }
            Provider::Antigravity | Provider::Bonsai
                if value["event"] == "step_update"
                    && value["step_update"]["step_type"] == "tool" =>
            {
                let step = &value["step_update"];
                let info = &step["tool_info"];
                let command = info["parameters"]["CommandLine"].as_str();
                if let Some(index) = step["step_index"].as_u64() {
                    let newer = self
                        .agy_last_probe
                        .as_ref()
                        .is_none_or(|(last, _)| index > *last);
                    if newer
                        || (command.is_some()
                            && self
                                .agy_last_probe
                                .as_ref()
                                .is_some_and(|(last, _)| index == *last))
                    {
                        let operations = OPERATIONS
                            .iter()
                            .enumerate()
                            .filter_map(|(i, op)| {
                                let cmd = command.unwrap_or("");
                                (step["tool_name"] == "run_command"
                                    && (cmd
                                        .contains(&format!("VELUM_ACCESS_{}_{op}_BEGIN", self.id))
                                        || (["directory_listing", "cleanup"].contains(op)
                                            && cmd.contains(&self.marker(op)))))
                                .then_some(i)
                            })
                            .collect();
                        self.agy_last_probe = Some((index, operations));
                    }
                }
                if !matches!(step["state"].as_str(), Some("DONE" | "ERROR")) {
                    return;
                }
                let error = info["error"]["message"]
                    .as_str()
                    .or_else(|| info["error"].as_str());
                self.output(
                    error.unwrap_or_else(|| info["output"].as_str().unwrap_or("")),
                    info["parameters"]["CommandLine"].as_str().unwrap_or(""),
                    info["exit_code"].as_i64(),
                );
            }
            Provider::Antigravity | Provider::Bonsai
                if value["event"] == "result"
                    && value["result"]["denied_actions"]
                        .as_array()
                        .is_some_and(|actions| {
                            actions.iter().any(|a| a["action"] == "command")
                        }) =>
            {
                self.permission_denied();
            }
            Provider::Claude if value["type"] == "assistant" => {
                if let Some(blocks) = value["message"]["content"].as_array() {
                    for block in blocks {
                        if block["type"] == "tool_use" && block["name"] == "Bash" {
                            if let (Some(id), Some(cmd)) =
                                (block["id"].as_str(), block["input"]["command"].as_str())
                            {
                                self.claude_commands.insert(id.into(), cmd.into());
                            }
                        }
                    }
                }
            }
            Provider::Claude if value["type"] == "user" => {
                if let Some(blocks) = value["message"]["content"].as_array() {
                    for block in blocks {
                        if block["type"] != "tool_result" {
                            continue;
                        }
                        let Some(id) = block["tool_use_id"].as_str() else {
                            continue;
                        };
                        let command = self.claude_commands.remove(id).unwrap_or_default();
                        let output = if let Some(s) = block["content"].as_str() {
                            s.to_owned()
                        } else if let Some(items) = block["content"].as_array() {
                            items
                                .iter()
                                .filter_map(|item| item["text"].as_str().or_else(|| item.as_str()))
                                .collect::<Vec<_>>()
                                .join("\n")
                        } else {
                            String::new()
                        };
                        let exit_code = block["is_error"].as_bool().map(|e| if e { 1 } else { 0 });
                        self.output(&output, &command, exit_code);
                    }
                }
            }
            _ => {} // Assistant text, echoed commands and process exit are not evidence.
        }
    }
    pub fn permission_denied(&mut self) {
        let Some((_, operations)) = self.agy_last_probe.take() else {
            return;
        };
        for index in operations {
            let check = &self.report.checks[index];
            if check.status == Status::Untested
                || check.error_code.as_deref() == Some("missing_evidence")
            {
                self.report.record(OPERATIONS[index], Status::Blocked,
                    "Antigravity rejected the pending command under its headless permission policy.",
                    Some("provider_policy".into()), None);
            }
        }
    }
    pub fn output(&mut self, output: &str, command: &str, exit: Option<i64>) {
        for op in OPERATIONS {
            let marker = self.marker(op);
            let passed = output.lines().any(|line| line.trim() == marker);
            let relevant = passed
                || output
                    .lines()
                    .any(|line| line.trim() == format!("VELUM_ACCESS_{}_{op}_BEGIN", self.id))
                || (["directory_listing", "cleanup"].contains(&op) && command.contains(&marker))
                || command.contains(&format!("VELUM_ACCESS_{}_{op}_BEGIN", self.id))
                || (op == "known_file_read"
                    && command.contains(&self.id)
                    && command.contains("known.txt"))
                || (op == "read_back"
                    && command.contains(&self.id)
                    && (command.contains("Get-Content") || command.contains("ReadAllText"))
                    && command.contains("probe.txt"));
            if !relevant {
                continue;
            }
            if let Some((status, detail, code)) = failure(output) {
                self.report
                    .record(op, status, detail, Some(code.into()), exit);
            } else if exit.is_some_and(|n| n != 0) {
                self.report.record(
                    op,
                    Status::Fail,
                    "Provider command failed.",
                    Some("command_exit".into()),
                    exit,
                );
            } else if passed {
                self.report.record(
                    op,
                    Status::Pass,
                    "Expected probe evidence observed in provider tool output.",
                    None,
                    exit,
                );
            } else {
                self.report.record(
                    op,
                    Status::Fail,
                    "Tool ran without the expected probe evidence.",
                    Some("missing_evidence".into()),
                    exit,
                );
            }
        }
    }
    #[cfg(test)]
    pub fn observe_error(&mut self, text: &str) {
        for evidence in error_evidence(&self.id, text) {
            self.record_failure(&evidence);
        }
    }
    pub fn record_failure(&mut self, evidence: &OperationFailure) {
        self.report.record(
            evidence.operation,
            evidence.status,
            evidence.detail,
            Some(evidence.code.into()),
            None,
        );
    }
    pub fn finish(&mut self) -> Report {
        self.report.running = false;
        self.report.checked_at = crate::automation::now();
        // A host absence check can contradict provider cleanup, never establish it.
        if self.report.checks[5].status == Status::Pass && self.target.exists() {
            self.report.record(
                "cleanup",
                Status::Fail,
                "Provider reported cleanup, but the host still sees the probe.",
                Some("probe_remaining".into()),
                None,
            );
        }
        self.cleanup();
        self.report.clone()
    }
    fn cleanup(&mut self) {
        if !self.owned {
            return;
        }
        let result = (|| -> std::io::Result<()> {
            let meta = fs::symlink_metadata(&self.root)?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(std::io::Error::other("probe directory replaced"));
            }
            // Only the unique workspace target and our reserved fixture; no recursion.
            for file in [&self.target, &self.known] {
                match fs::remove_file(file) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e),
                }
            }
            fs::remove_dir(&self.root)
        })();
        self.report.host_cleanup = Some(Check {
            operation: "probe_fixture_cleanup".into(), status: if result.is_ok() { Status::Pass } else { Status::Fail },
            path: self.root.display().to_string(), checked_at: Some(crate::automation::now()), environment: "Velum host process".into(),
            detail: if result.is_ok() { "Host removed the owned probe fixtures. This is not evidence of agent cleanup." } else { "Host cleanup failed. Inspect the reported probe directory; no recursive removal was attempted." }.into(),
            error_code: result.as_ref().err().map(|e| format!("{:?}/os={:?}", e.kind(), e.raw_os_error())), exit_code: None,
        });
        if result.is_ok() {
            self.owned = false;
        }
    }
}
impl Drop for Probe {
    fn drop(&mut self) {
        self.cleanup();
    }
}
