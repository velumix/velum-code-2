//! Evidence for one workspace, provider session and permission revision. Host
//! observations never establish provider access. Only tool results count.
use crate::providers::Provider;
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

pub const OPERATIONS: [&str; 6] = [
    "directory_listing",
    "known_file_read",
    "file_creation",
    "file_editing",
    "read_back",
    "cleanup",
];

pub const COLLECTION_DETAIL: &str = "This snapshot records only Test agent access turns in this session. Ordinary chat tool calls do not update this snapshot. Untested means no diagnostic evidence, not that access is unavailable.";
pub const PROFILE_ROOT_GUIDANCE: &str = "Choose a project folder and Apply it before coding in Codex Standard mode. The Windows sandbox can deny listing and file creation at the user-profile root even when files below it are accessible. Test agent access can check this folder without changing permissions.";

/// Compare resolved paths, so casing, trailing separators, `..` and junctions
/// cannot disguise a profile-root selection. This does not inspect ACLs or grant access.
pub fn is_profile_root(workspace: &Path) -> bool {
    cfg!(windows)
        && fs::canonicalize(workspace).ok().is_some_and(|selected| {
            fs::canonicalize(crate::pty::home_dir())
                .ok()
                .is_some_and(|home| selected == home)
        })
}

pub fn project_required(workspace: &Path, provider: Provider, yolo: bool) -> bool {
    provider == Provider::Codex && !yolo && is_profile_root(workspace)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Pass,
    Fail,
    Blocked,
    Untested,
}

#[derive(Clone, Debug, Serialize)]
pub struct Check {
    pub operation: String,
    pub status: Status,
    pub path: String,
    pub checked_at: Option<u64>,
    pub environment: String,
    pub detail: String,
    pub error_code: Option<String>,
    pub exit_code: Option<i64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub checked_at: u64,
    pub environment: String,
    pub checks: Vec<Check>,
    pub running: bool,
    pub revision: u64,
    pub permission_mode: String,
    pub host_cleanup: Option<Check>,
}

pub fn mode(yolo: bool) -> &'static str {
    if yolo {
        "yolo"
    } else {
        "standard"
    }
}

impl Report {
    pub fn untested(path: &Path, environment: String, yolo: bool, revision: u64) -> Self {
        Self {
            checked_at: crate::automation::now(),
            environment: environment.clone(),
            running: false,
            revision,
            permission_mode: mode(yolo).into(),
            host_cleanup: None,
            checks: OPERATIONS
                .iter()
                .map(|op| Check {
                    operation: (*op).into(),
                    status: Status::Untested,
                    path: path.display().to_string(),
                    checked_at: None,
                    environment: environment.clone(),
                    detail: "No diagnostic operation evidence for this session and permission mode. Ordinary tool results still stand; only an explicit Test agent access turn records evidence in these checks.".into(),
                    error_code: None,
                    exit_code: None,
                })
                .collect(),
        }
    }
    fn record(
        &mut self,
        op: &str,
        status: Status,
        detail: &str,
        code: Option<String>,
        exit: Option<i64>,
    ) {
        if let Some(check) = self.checks.iter_mut().find(|c| c.operation == op) {
            check.status = status;
            check.checked_at = Some(crate::automation::now());
            check.detail = detail.into();
            check.error_code = code;
            check.exit_code = exit;
        }
    }
    pub fn invalidate(&mut self, revision: u64, yolo: bool) {
        self.revision = revision;
        self.permission_mode = mode(yolo).into();
        self.running = false;
        self.host_cleanup = None;
        for c in &mut self.checks {
            c.status = Status::Untested;
            c.checked_at = None;
            c.error_code = None;
            c.exit_code = None;
            c.detail =
                "Invalidated by a provider session or permission change. This evidence no longer applies; only an explicit Test agent access turn records new evidence.".into();
        }
    }
}

/// Error descriptions are allowlisted, never copied from command output (which
/// can contain credentials, private paths, command text or file contents).
pub fn failure(text: &str) -> Option<(Status, &'static str, &'static str)> {
    let lower = text.to_ascii_lowercase();
    if [
        "blocked by policy",
        "rejected",
        "auto-denied",
        "soft-denied",
        "approval required",
        "cannot prompt",
        "user denied permission",
        "permission check failed",
    ]
    .iter()
    .any(|s| lower.contains(s))
    {
        Some((
            Status::Blocked,
            "Provider policy rejected the operation; execution was not confirmed.",
            "provider_policy",
        ))
    } else if [
        "access is denied",
        "access denied",
        "unauthorizedaccessexception",
        "permissiondenied",
        "permission denied",
    ]
    .iter()
    .any(|s| lower.contains(s))
    {
        Some((
            Status::Fail,
            "The execution environment denied filesystem access.",
            "access_denied",
        ))
    } else if [
        "pathnotfound",
        "itemnotfoundexception",
        "cannot find path",
        "filenotfoundexception",
    ]
    .iter()
    .any(|s| lower.contains(s))
    {
        Some((
            Status::Fail,
            "The probe path was not found in this execution environment.",
            "path_not_found",
        ))
    } else if !only_native_command_errors(text)
        && (lower.contains("categoryinfo")
            || lower.contains("fullyqualifiederrorid")
            || lower.contains("exception"))
    {
        Some((
            Status::Fail,
            "PowerShell reported an error, regardless of its process exit code.",
            "powershell_error",
        ))
    } else {
        None
    }
}

/// PowerShell wraps stderr from native processes (cargo, git, npm progress)
/// in an error record when the caller merges streams. `NativeCommandError` is
/// that wrapper, not a PowerShell failure: the native exit code is the signal.
fn only_native_command_errors(text: &str) -> bool {
    let ids: Vec<&str> = text
        .lines()
        .filter_map(|line| {
            line.trim_start()
                .strip_prefix("+ FullyQualifiedErrorId :")
                .map(str::trim)
        })
        .collect();
    !ids.is_empty() && ids.iter().all(|id| id.starts_with("NativeCommandError"))
}

pub fn powershell_error(text: &str) -> bool {
    text.lines()
        .any(|line| line.trim_start().starts_with("+ CategoryInfo"))
        && text
            .lines()
            .any(|line| line.trim_start().starts_with("+ FullyQualifiedErrorId"))
        && !only_native_command_errors(text)
}

pub struct OperationFailure {
    pub operation: &'static str,
    status: Status,
    detail: &'static str,
    code: &'static str,
}

pub fn error_evidence(id: &str, text: &str) -> Vec<OperationFailure> {
    if !text.contains(id) {
        return vec![];
    }
    let Some((status, detail, code)) = failure(text) else {
        return vec![];
    };
    let tagged: Vec<_> = OPERATIONS
        .into_iter()
        .filter(|op| text.contains(&format!("VELUM_ACCESS_{id}_{op}_BEGIN")))
        .collect();
    let operations = if tagged.is_empty() {
        OPERATIONS
            .into_iter()
            .filter(|op| {
                text.contains(&format!("VELUM_ACCESS_{id}_{op}_PASS"))
                    || (*op == "known_file_read" && text.contains("known.txt"))
            })
            .collect()
    } else {
        tagged
    };
    operations
        .into_iter()
        .map(|operation| OperationFailure {
            operation,
            status,
            detail,
            code,
        })
        .collect()
}

fn io_error(report: &mut Report, op: &str, error: std::io::Error) {
    report.record(
        op,
        Status::Fail,
        match error.kind() {
            std::io::ErrorKind::PermissionDenied => "Host filesystem access denied.",
            std::io::ErrorKind::NotFound => "Host probe path does not exist.",
            std::io::ErrorKind::AlreadyExists => {
                "Exclusive probe creation refused an existing path."
            }
            _ => "Host filesystem operation failed.",
        },
        Some(format!("{:?}/os={:?}", error.kind(), error.raw_os_error())),
        None,
    );
}

fn exclusive(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(data)?;
    file.sync_all()
}

pub fn host_probe(path: &Path, write: bool) -> Report {
    let mut report = Report::untested(path, "Velum host process".into(), false, 0);
    match fs::read_dir(path).and_then(|entries| {
        for e in entries {
            e?;
        }
        Ok(())
    }) {
        Ok(()) => report.record(
            "directory_listing",
            Status::Pass,
            "Host enumerated the selected directory.",
            None,
            None,
        ),
        Err(e) => io_error(&mut report, "directory_listing", e),
    }
    if !write {
        return report;
    }
    let mut probe = Probe::prepare(path, "Velum host process".into(), false, 0);
    probe.report.checks[0] = report.checks[0].clone();
    if !probe.owned {
        return probe.finish();
    }
    let known = fs::read(&probe.known).and_then(|bytes| {
        if bytes == probe.marker("known_file_read").as_bytes() {
            Ok(())
        } else {
            Err(std::io::Error::other("mismatch"))
        }
    });
    match known {
        Ok(()) => probe.report.record(
            "known_file_read",
            Status::Pass,
            "Host read the known fixture and checked its contents.",
            None,
            None,
        ),
        Err(e) => io_error(&mut probe.report, "known_file_read", e),
    }
    let created = exclusive(&probe.target, b"probe-one");
    let owned_target = created.is_ok();
    match created {
        Ok(()) => probe.report.record(
            "file_creation",
            Status::Pass,
            "Host exclusively created the probe.",
            None,
            None,
        ),
        Err(e) => io_error(&mut probe.report, "file_creation", e),
    }
    if owned_target {
        let edit = fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&probe.target)
            .and_then(|mut f| f.write_all(b"probe-two"));
        match edit {
            Ok(()) => probe.report.record(
                "file_editing",
                Status::Pass,
                "Host edited the owned probe.",
                None,
                None,
            ),
            Err(e) => io_error(&mut probe.report, "file_editing", e),
        }
        let read = fs::read(&probe.target).and_then(|s| {
            if s == b"probe-two" {
                Ok(())
            } else {
                Err(std::io::Error::other("mismatch"))
            }
        });
        match read {
            Ok(()) => probe.report.record(
                "read_back",
                Status::Pass,
                "Host verified the edited bytes.",
                None,
                None,
            ),
            Err(e) => io_error(&mut probe.report, "read_back", e),
        }
        match fs::remove_file(&probe.target) {
            Ok(()) => probe.report.record(
                "cleanup",
                Status::Pass,
                "Host removed the probe file.",
                None,
                None,
            ),
            Err(e) => io_error(&mut probe.report, "cleanup", e),
        }
    }
    probe.finish()
}

/// Export only the known schema. Replace paths structurally; no raw output,
/// identities, environment variables or provider configuration are exported.
pub fn sanitized(report: &Report) -> Value {
    fn path_alias(path: &str, suffix: &str) -> String {
        // The generated probe basename is safe to share and lets a user find a
        // failed cleanup without disclosing their username or project name.
        if let Some(name) = Path::new(path).file_name().and_then(|n| n.to_str()) {
            if name
                .strip_prefix(".velum-access-")
                .and_then(|n| n.strip_suffix(".probe.txt"))
                .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
            {
                return format!("<selected-project>/{name}");
            }
        }
        let probe = Path::new(path)
            .ancestors()
            .filter_map(|p| p.file_name()?.to_str())
            .find(|name| {
                name.strip_prefix(".velum-access-")
                    .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
            })
            .unwrap_or("<unique-probe>");
        format!("<selected-project>/{probe}{suffix}")
    }
    let mut value = serde_json::to_value(report).unwrap_or(Value::Null);
    if let Some(checks) = value["checks"].as_array_mut() {
        for check in checks {
            let path = check["path"].as_str().unwrap_or("");
            check["path"] = json!(match check["operation"].as_str() {
                Some("directory_listing") => "<selected-project>".into(),
                Some("known_file_read") => path_alias(path, "/known.txt"),
                _ => path_alias(path, "/probe.txt"),
            });
        }
    }
    if value["host_cleanup"].is_object() {
        value["host_cleanup"]["path"] = json!(path_alias(
            value["host_cleanup"]["path"].as_str().unwrap_or(""),
            ""
        ));
    }
    value
}

/// Read only the active Codex thread's permission metadata, never export log
/// text. CLI flags are requests; managed policy may change effective settings.
pub fn codex_restrictions(session: &str) -> Value {
    if uuid::Uuid::parse_str(session).is_err() {
        return json!({"status":"untested","detail":"Provider has not returned a session ID."});
    }
    let home = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::pty::home_dir().join(".codex"));
    let suffix = format!("-{session}.jsonl");
    fn find(root: &Path, suffix: &str, depth: usize, budget: &mut usize) -> Option<PathBuf> {
        for entry in fs::read_dir(root).ok()?.flatten() {
            if *budget == 0 {
                return None;
            }
            *budget -= 1;
            let kind = entry.file_type().ok()?;
            if kind.is_file() && entry.file_name().to_string_lossy().ends_with(suffix) {
                return Some(entry.path());
            }
            if kind.is_dir() && depth > 0 {
                if let Some(p) = find(&entry.path(), suffix, depth - 1, budget) {
                    return Some(p);
                }
            }
        }
        None
    }
    let untested = json!({"status":"untested","detail":"Effective restrictions could not be read from active provider metadata; launch flags alone do not prove them."});
    let Some(path) = find(&home.join("sessions"), &suffix, 3, &mut 30000) else {
        return untested;
    };
    let Ok(file) = fs::File::open(path) else {
        return untested;
    };
    if file
        .metadata()
        .map(|m| m.len() > 32 * 1024 * 1024)
        .unwrap_or(true)
    {
        return untested;
    }

    use std::io::BufRead;
    let mut latest = None;
    for line in std::io::BufReader::new(file.take(32 * 1024 * 1024))
        .lines()
        .map_while(Result::ok)
    {
        if let Ok(v) = serde_json::from_str::<Value>(&line) {
            if v["type"] == "turn_context" {
                let p = &v["payload"];
                let sandbox = p["sandbox_policy"]["type"].as_str().filter(|s| {
                    [
                        "read-only",
                        "workspace-write",
                        "danger-full-access",
                        "external-sandbox",
                    ]
                    .contains(s)
                });
                let approval = p["approval_policy"]
                    .as_str()
                    .filter(|s| ["never", "on-request", "on-failure", "untrusted"].contains(s));
                latest = Some(
                    json!({"status":"pass","source":"active Codex turn_context metadata","checked_at":crate::automation::now(),"sandbox":sandbox,"approval_policy":approval,"network_access":p["sandbox_policy"]["network_access"].as_bool(),"file_system":p["permission_profile"]["file_system"]["type"].as_str().filter(|s| ["restricted","unrestricted"].contains(s)),"network":p["permission_profile"]["network"].as_str().filter(|s| ["restricted","enabled","disabled"].contains(s))}),
                );
            }
        }
    }
    latest.unwrap_or(untested)
}

mod probe;
pub use probe::Probe;
#[cfg(test)]
mod tests;
