//! Provider identities are fixed; shell commands never come from the web client.
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{LazyLock, Mutex},
    time::UNIX_EPOCH,
};

#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq, Hash, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    #[default]
    Muse,
    Codex,
    Claude,
    Hermes,
    Antigravity,
    Bonsai,
    OpenCode,
    SubQ,
    MiMo,
    SillyTavern,
}

impl Provider {
    /// Every provider, in picker display order.
    pub const ALL: [Provider; 10] = [
        Provider::Muse,
        Provider::Codex,
        Provider::Claude,
        Provider::Hermes,
        Provider::Antigravity,
        Provider::Bonsai,
        Provider::OpenCode,
        Provider::SubQ,
        Provider::MiMo,
        Provider::SillyTavern,
    ];

    pub fn command(self) -> &'static str {
        match self {
            Self::Muse => "muse",
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::Hermes => "hermes",
            Self::Antigravity => "agy",
            Self::Bonsai => "bonsai",
            Self::OpenCode => "opencode",
            Self::SubQ => "subq",
            Self::MiMo => "mimo",
            Self::SillyTavern => "sillytavern",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Muse => "Muse",
            Self::Codex => "Codex",
            Self::Claude => "Claude",
            Self::Hermes => "Hermes",
            Self::Antigravity => "Antigravity",
            Self::Bonsai => "Bonsai",
            Self::OpenCode => "OpenCode",
            Self::SubQ => "SubQ",
            Self::MiMo => "MiMo Code",
            Self::SillyTavern => "SillyTavern",
        }
    }
    pub fn resolve(self) -> Option<PathBuf> {
        let mut paths: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).collect())
            .unwrap_or_default();
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let local = PathBuf::from(local);
            paths.extend([
                local.join("Programs/muse"),
                local.join("Programs/OpenAI/Codex/bin"),
                local.join("Programs/claude"),
                local.join("agy/bin"),
                local.join("Programs/opencode"),
            ]);
        }
        if let Some(appdata) = std::env::var_os("APPDATA") {
            paths.push(PathBuf::from(appdata).join("npm"));
        }
        paths.push(crate::pty::home_dir().join("Bonsai-2/bin"));
        paths.push(crate::pty::home_dir().join(".local/bin"));
        // MiMo Code's installer drops `mimo.exe` here without touching PATH.
        paths.push(crate::pty::home_dir().join(".mimocode/bin"));
        if self == Self::Codex {
            let mut candidates: Vec<PathBuf> = Vec::new();
            let mut push_unique = |candidate: PathBuf| {
                if !candidate.is_file() {
                    return;
                }
                let duplicate = candidates.iter().any(|existing| {
                    if cfg!(windows) {
                        existing
                            .to_string_lossy()
                            .eq_ignore_ascii_case(&candidate.to_string_lossy())
                    } else {
                        existing == &candidate
                    }
                });
                if !duplicate {
                    candidates.push(candidate);
                }
            };
            if let Some(explicit) = std::env::var_os("CODEX_CLI_PATH") {
                push_unique(PathBuf::from(explicit));
            }
            #[cfg(windows)]
            if let Ok(entries) = std::fs::read_dir(r"C:\Program Files\WindowsApps") {
                for entry in entries.flatten() {
                    let name = entry.file_name();
                    if name.to_string_lossy().starts_with("OpenAI.Codex_") {
                        push_unique(entry.path().join("app/resources/codex.exe"));
                    }
                }
            }
            let extensions = if cfg!(windows) {
                vec![".exe", ".cmd", ".bat", ".com", ".ps1", ""]
            } else {
                vec![""]
            };
            for dir in paths {
                for extension in &extensions {
                    push_unique(dir.join(format!("{}{extension}", self.command())));
                }
            }
            return select_best_codex_binary(candidates);
        }
        if self == Self::Hermes {
            if let Some(local) = std::env::var_os("LOCALAPPDATA") {
                paths.push(PathBuf::from(&local).join("Microsoft/WindowsApps"));
                paths.push(PathBuf::from(&local).join("hermes/bin"));
            }
            if let Ok(entries) = std::fs::read_dir(r"C:\Program Files\WindowsApps") {
                for entry in entries.flatten() {
                    let name = entry.file_name();
                    if name
                        .to_string_lossy()
                        .starts_with("NousResearchInc.HermesAgent_")
                    {
                        paths.push(entry.path().join("app/resources/agent-payload/bin"));
                    }
                }
            }
        }
        let extensions = if cfg!(windows) {
            vec![".exe", ".cmd", ".bat", ".com", ".ps1", ""]
        } else {
            vec![""]
        };
        for dir in paths {
            for extension in &extensions {
                let path = dir.join(format!("{}{extension}", self.command()));
                if path.is_file() {
                    if self == Self::Muse {
                        if let Some(native) = resolve_native_muse_binary(&path) {
                            return Some(native);
                        }
                    }
                    return Some(path);
                }
            }
        }
        None
    }
    pub fn missing(self) -> String {
        if self == Self::Antigravity {
            return "Antigravity CLI was not found. Install `agy`, refresh providers, then choose Sign in.".into();
        }
        if self == Self::Claude {
            return "Claude Code CLI was not found. Install `claude`, refresh providers, then choose Sign in.".into();
        }
        if self == Self::Bonsai {
            return "Bonsai CLI was not found. Check C:\\Users\\c0dec\\Bonsai-2\\bin\\bonsai.exe, then refresh.".into();
        }
        if self == Self::OpenCode {
            return "OpenCode CLI was not found. Install `opencode` (https://opencode.ai/docs), then refresh.".into();
        }
        if self == Self::SubQ {
            return "SubQ bridge was not found. Run scripts/install-subq.ps1 from the Velum Code repo, then refresh.".into();
        }
        if self == Self::MiMo {
            return "MiMo Code CLI was not found. Install `mimo` (https://mimo.xiaomi.com), then refresh.".into();
        }
        if self == Self::SillyTavern {
            return "SillyTavern bridge was not found. Run scripts/install-sillytavern.ps1 from the Velum Code repo, start SillyTavern, then refresh.".into();
        }
        if self == Self::Hermes {
            return "Hermes Agent CLI was not found. Install Hermes (https://hermes-agent.nousresearch.com/docs) and refresh.".into();
        }
        format!("{} CLI was not found. Install `{}` and sign in using the Terminal view, then try again.", self.label(), self.command())
    }
    pub fn input(self, prompt: &str) -> String {
        if matches!(self, Self::Antigravity | Self::Bonsai) {
            format!(
                "{}\n",
                serde_json::json!({"event":"user", "message":{"content":prompt}})
            )
        } else {
            prompt.into()
        }
    }
    pub fn setup_url(self) -> &'static str {
        match self {
            Provider::Muse => "https://github.com/velumix/VelumCode#providers",
            Provider::Codex => "https://developers.openai.com/codex/cli/",
            Provider::Claude => "https://code.claude.com/docs/en/overview",
            Provider::Hermes => "https://hermes-agent.nousresearch.com/docs",
            Provider::Antigravity => "https://antigravity.google/docs/getting-started?tab=cli",
            Provider::Bonsai => "http://localhost:8080",
            Provider::OpenCode => "https://opencode.ai/docs",
            Provider::SubQ => "https://console.subq.ai/api-keys",
            Provider::MiMo => "https://platform.xiaomimimo.com",
            Provider::SillyTavern => "https://docs.sillytavern.app/",
        }
    }

    pub fn login_cli_command(self) -> Option<&'static str> {
        match self {
            Provider::Muse => Some("muse login"),
            Provider::Codex => Some("codex login"),
            Provider::Claude => Some("claude auth login"),
            Provider::Hermes => Some("hermes login"),
            Provider::Antigravity => Some("agy"),
            Provider::OpenCode => Some("opencode auth login"),
            Provider::MiMo => Some("mimo auth login"),
            Provider::Bonsai | Provider::SubQ | Provider::SillyTavern => None,
        }
    }

    pub fn logout_cli_command(self) -> Option<&'static str> {
        match self {
            Provider::Muse => Some("muse logout"),
            Provider::Codex => Some("codex logout"),
            Provider::Claude => Some("claude auth logout"),
            Provider::Hermes => Some("hermes logout"),
            Provider::OpenCode => Some("opencode auth logout"),
            Provider::MiMo => Some("mimo auth logout"),
            Provider::Antigravity | Provider::Bonsai | Provider::SubQ | Provider::SillyTavern => {
                None
            }
        }
    }

    pub fn auth_kind_label(self) -> &'static str {
        match self {
            Provider::Claude => "OAuth",
            Provider::Hermes => "Multi-Provider / Portal",
            Provider::Antigravity => "Google OAuth",
            Provider::Codex => "ChatGPT OAuth",
            Provider::Muse => "Meta OAuth",
            Provider::MiMo => "MiMo OAuth",
            Provider::OpenCode => "Multi-Provider OAuth",
            Provider::SubQ => "API Key",
            Provider::Bonsai => "Local Runtime",
            Provider::SillyTavern => "Local Bridge",
        }
    }
}

pub fn exec_command(
    provider: Provider,
    path: &Path,
    session: &str,
    workspace: &Path,
    prompt: &Path,
    yolo: bool,
    options: &crate::provider_models::RunOptions,
) -> Result<Command, String> {
    options.validate(provider)?;
    let mut cmd = if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("ps1"))
    {
        let mut cmd = Command::new("powershell");
        cmd.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(path);
        cmd
    } else {
        Command::new(path)
    };
    match provider {
        Provider::Muse => {
            cmd.arg("serve");
            if !options.model.is_empty() {
                cmd.arg("--model").arg(&options.model);
            }
            if yolo {
                cmd.args(["--disable-sandbox", "--trust-workspace"]);
            }
            // Prompts, approval policy and decisions travel over the owned MSP
            // connection; closing stdin would end the host before a reply.
            cmd.stdin(Stdio::piped());
        }
        Provider::Codex => {
            cmd.args(["app-server", "--listen", "stdio://"]);
            cmd.arg("-c").arg(if yolo {
                "approval_policy=\"never\""
            } else {
                "approval_policy=\"on-request\""
            });
            cmd.args(["-c", "approvals_reviewer=\"user\""]);
            cmd.arg("-c").arg(if yolo {
                "sandbox_mode=\"danger-full-access\""
            } else {
                "sandbox_mode=\"workspace-write\""
            });
            cmd.arg("-c").arg(format!(
                "sandbox_workspace_write.writable_roots={}",
                serde_json::to_string(&[workspace.display().to_string()])
                    .map_err(|e| e.to_string())?
            ));
            cmd.stdin(Stdio::piped());
        }
        Provider::Claude => {
            // Claude Code's SDK host protocol: the turn arrives as a
            // stream-json message, and permission prompts and questions are
            // answered from Velum's chat over the same private connection.
            cmd.args([
                "--print",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--verbose",
                "--include-partial-messages",
            ]);
            cmd.args(options.args(provider));
            if !session.is_empty() {
                cmd.arg("--resume").arg(session);
            }
            if yolo {
                cmd.arg("--dangerously-skip-permissions");
            } else {
                cmd.args([
                    "--permission-mode",
                    "default",
                    "--permission-prompt-tool",
                    "stdio",
                ]);
            }
            cmd.stdin(Stdio::piped());
        }
        Provider::Antigravity | Provider::Bonsai => {
            if provider == Provider::Bonsai {
                cmd.env("PYTHONUTF8", "1").env("PYTHONIOENCODING", "utf-8");
            }
            cmd.args([
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
            ]);
            cmd.args(options.args(provider));
            if !session.is_empty() {
                cmd.arg("--conversation").arg(session);
            }
            if yolo {
                cmd.arg("--dangerously-skip-permissions");
            }
            cmd.stdin(std::fs::File::open(prompt).map_err(|e| e.to_string())?);
        }
        Provider::OpenCode => {
            // `opencode run --format json` on stdin (prompt file), sessions
            // resume by opencode's own id. No control client: tools run
            // under OpenCode's own permissions, `--auto` is YOLO.
            cmd.args(["run", "--format", "json"]);
            if !options.model.is_empty() {
                // `-m provider/model` (`opencode/...` from `opencode models`).
                cmd.arg("--model").arg(&options.model);
            }
            if !session.is_empty() {
                cmd.arg("--session").arg(session);
            }
            if yolo {
                cmd.arg("--auto");
            }
            // The key saved for the SubQ bridge also feeds OpenCode: the
            // user's `subq` OpenCode provider references
            // `{env:SUBQ_API_KEY}`, so SubQ models run with OpenCode's
            // file/shell tools without a second copy of the key.
            if let Some(key) = crate::subq::effective_key() {
                cmd.env("SUBQ_API_KEY", key);
            }
            cmd.stdin(std::fs::File::open(prompt).map_err(|e| e.to_string())?);
        }
        Provider::MiMo => {
            // MiMo Code is an OpenCode fork: same `run --format json` stream
            // and `ses_…` ids, but YOLO is `--dangerously-skip-permissions`
            // (OpenCode's `--auto` does not exist here).
            cmd.args(["run", "--format", "json"]);
            if !options.model.is_empty() {
                // `-m provider/model` (`xiaomi/...` from `mimo models`).
                cmd.arg("--model").arg(&options.model);
            }
            if !session.is_empty() {
                cmd.arg("--session").arg(session);
            }
            if yolo {
                cmd.arg("--dangerously-skip-permissions");
            }
            cmd.stdin(std::fs::File::open(prompt).map_err(|e| e.to_string())?);
        }
        Provider::SubQ => {
            // The bridge (`subq run --format json`, prompt on stdin) calls
            // SubQ's API and emits OpenCode-shaped events. It has no tools
            // of its own, so YOLO changes nothing. The key reaches only
            // this process, via env, never argv or logs.
            cmd.args(["run", "--format", "json"]);
            if !options.model.is_empty() {
                cmd.arg("--model").arg(&options.model);
            }
            if !options.reasoning.is_empty() {
                cmd.arg("--effort").arg(&options.reasoning);
            }
            if !session.is_empty() {
                cmd.arg("--session").arg(session);
            }
            if let Some(key) = crate::subq::effective_key() {
                cmd.env("SUBQ_API_KEY", key);
            }
            if let Some(file) = crate::subq::key_file() {
                cmd.env("VELUM_SUBQ_KEY_FILE", file);
            }
            cmd.stdin(std::fs::File::open(prompt).map_err(|e| e.to_string())?);
        }
        Provider::Hermes => {
            // Hermes Agent one-shot JSONL stream (`hermes chat --query-file <file> --oneshot --format stream-json`).
            // Session IDs are emitted on `system/init` and terminal `result`, and resumed with `--resume`.
            cmd.env("PYTHONUTF8", "1").env("PYTHONIOENCODING", "utf-8");
            cmd.args(["chat", "--query-file"])
                .arg(prompt)
                .args(["--oneshot", "--format", "stream-json", "--in"])
                .arg(workspace);
            cmd.args(options.args(provider));
            if !session.is_empty() {
                cmd.arg("--resume").arg(session);
            }
            if yolo {
                cmd.arg("--yolo");
            }
            cmd.stdin(Stdio::null());
        }
        Provider::SillyTavern => {
            // The bridge (`sillytavern run --format json`, prompt on stdin)
            // drives a running SillyTavern server's configured Chat
            // Completion connection and emits OpenCode-shaped events. It has
            // no tools of its own, so YOLO changes nothing. ST URL/source/
            // model overrides ride the inherited SILLYTAVERN_* environment.
            cmd.args(["run", "--format", "json"]);
            if !options.model.is_empty() {
                cmd.arg("--model").arg(&options.model);
            }
            if !session.is_empty() {
                cmd.arg("--session").arg(session);
            }
            cmd.stdin(std::fs::File::open(prompt).map_err(|e| e.to_string())?);
        }
    }
    cmd.current_dir(workspace)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Ensure user toolchain directories (.rokit, Gojo, Bonsai-2) are available on PATH
    // even if Velum Code launched before User PATH was refreshed.
    {
        let home = crate::pty::home_dir();
        let extra_dirs = [
            home.join("Bonsai-2").join("bin"),
            home.join(".local").join("bin"),
            home.join(".rokit").join("bin"),
            home.join("OneDrive")
                .join("Desktop")
                .join("Studio")
                .join("Gojo"),
        ];
        let mut current: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).collect())
            .unwrap_or_default();
        let mut prepend = Vec::new();
        for dir in extra_dirs {
            if dir.is_dir() && !current.iter().any(|existing| existing == &dir) {
                prepend.push(dir);
            }
        }
        if !prepend.is_empty() {
            prepend.append(&mut current);
            if let Ok(joined) = std::env::join_paths(prepend) {
                cmd.env("PATH", joined);
            }
        }
    }
    // The Windows sandbox account can differ from the desktop owner. Trust
    // just this selected repository in the child environment, never '*', ACLs
    // or the user's global Git config. Host git_status also applies it as -c.
    if let Some(root) = crate::workspace_tools::repository_root(workspace) {
        if let Some(count) = match std::env::var("GIT_CONFIG_COUNT") {
            Ok(count) => count.parse::<u32>().ok(),
            Err(std::env::VarError::NotPresent) => Some(0),
            Err(_) => None,
        }
        .filter(|n| *n < 100)
        {
            cmd.env("GIT_CONFIG_COUNT", (count + 1).to_string())
                .env(format!("GIT_CONFIG_KEY_{count}"), "safe.directory")
                .env(format!("GIT_CONFIG_VALUE_{count}"), root);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    Ok(cmd)
}

/// Strictly validates `.muse-launcher.ps1`'s `$version_pattern`:
/// `^[0-9]+\.[0-9]+\.[0-9]+-R[0-9]+(\.[0-9]+)?$`
fn is_valid_muse_version(version: &str) -> bool {
    if version.is_empty() || version.len() > 64 {
        return false;
    }
    let Some((semver, rev)) = version.split_once("-R") else {
        return false;
    };
    let mut sv = semver.split('.');
    let parts_ok = (0..3).all(|_| {
        sv.next()
            .is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    }) && sv.next().is_none();
    if !parts_ok {
        return false;
    }
    let mut rv = rev.split('.');
    let major_rev_ok = rv
        .next()
        .is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
    let minor_rev_ok = match rv.next() {
        None => true,
        Some(p) => !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) && rv.next().is_none(),
    };
    major_rev_ok && minor_rev_ok
}

/// On Windows, Muse's `muse.cmd` wrapper invokes PowerShell + a 768-line
/// `.muse-launcher.ps1` updater script on every launch (~600ms overhead) before
/// calling `muse-bin-<version>.exe`. When `.muse-version` and the matching
/// native binary already sit beside `muse.cmd`, launch the native `.exe`
/// directly (~27ms).
fn resolve_native_muse_binary(shim: &Path) -> Option<PathBuf> {
    let ext = shim.extension().and_then(|e| e.to_str())?;
    if !matches!(ext.to_ascii_lowercase().as_str(), "cmd" | "bat" | "ps1") {
        return None;
    }
    let dir = shim.parent()?;
    let version = std::fs::read_to_string(dir.join(".muse-version")).ok()?;
    let version = version.trim();
    if !is_valid_muse_version(version) {
        return None;
    }
    let candidate = dir.join(format!("muse-bin-{version}.exe"));
    candidate.is_file().then_some(candidate)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct CodexVersion {
    major: u64,
    minor: u64,
    patch: u64,
    /// Stable releases rank ahead of prereleases of the same major.minor.patch.
    stable: bool,
    prerelease: u64,
}

fn parse_codex_version(output: &str) -> Option<CodexVersion> {
    let token = output
        .split_whitespace()
        .find(|part| part.chars().next().is_some_and(|c| c.is_ascii_digit()))?;
    let (core, pre) = match token.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (token, None),
    };
    let mut nums = core.split('.');
    let major = nums.next()?.parse::<u64>().ok()?;
    let minor = nums.next()?.parse::<u64>().ok()?;
    let patch = nums.next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
    let prerelease = pre
        .and_then(|p| p.rsplit('.').next())
        .and_then(|n| n.parse::<u64>().ok())
        .unwrap_or(0);
    Some(CodexVersion {
        major,
        minor,
        patch,
        stable: pre.is_none(),
        prerelease,
    })
}

type CodexVersionCache = Mutex<HashMap<(PathBuf, u64), Option<CodexVersion>>>;

static CODEX_VERSION_CACHE: LazyLock<CodexVersionCache> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn probe_codex_version(path: &Path) -> Option<CodexVersion> {
    let modified = std::fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let key = (path.to_path_buf(), modified);
    if let Some(cached) = CODEX_VERSION_CACHE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&key)
        .copied()
    {
        return cached;
    }
    let mut cmd = if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("ps1"))
    {
        let mut c = Command::new("powershell");
        c.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(path);
        c
    } else {
        Command::new(path)
    };
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let parsed = cmd
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .and_then(|text| parse_codex_version(&text));
    CODEX_VERSION_CACHE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(key, parsed);
    parsed
}

/// Prefer the newest installed Codex binary when both a standalone CLI and the
/// Microsoft Store Codex Desktop package (`WindowsApps\OpenAI.Codex_*`) exist.
fn select_best_codex_binary(candidates: Vec<PathBuf>) -> Option<PathBuf> {
    if candidates.len() <= 1 {
        return candidates.into_iter().next();
    }
    let mut best_ix = 0usize;
    let mut best_ver = probe_codex_version(&candidates[0]);
    for (ix, candidate) in candidates.iter().enumerate().skip(1) {
        let ver = probe_codex_version(candidate);
        if ver > best_ver {
            best_ver = ver;
            best_ix = ix;
        }
    }
    candidates.into_iter().nth(best_ix)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_and_orders_codex_versions() {
        let old = parse_codex_version("codex-cli 0.157.0").unwrap();
        let alpha = parse_codex_version("codex-cli 0.178.0-alpha.5").unwrap();
        let alpha6 = parse_codex_version("codex-cli 0.178.0-alpha.6").unwrap();
        let stable = parse_codex_version("codex-cli 0.178.0").unwrap();
        assert!(alpha > old);
        assert!(alpha6 > alpha);
        assert!(stable > alpha6);
        assert!(parse_codex_version("not a version").is_none());
    }
    #[test]
    fn resolves_native_muse_binary_beside_cmd_shim() {
        let dir = std::env::temp_dir().join(format!("velum-muse-shim-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let shim = dir.join("muse.cmd");
        let native = dir.join("muse-bin-1.4.25-R9361.1.exe");
        std::fs::write(&shim, "@echo off").unwrap();
        std::fs::write(&native, "stub").unwrap();
        std::fs::write(dir.join(".muse-version"), "1.4.25-R9361.1\n").unwrap();
        assert_eq!(resolve_native_muse_binary(&shim), Some(native));

        // Reject traversal and malformed version strings.
        for bad in [
            "../evil",
            "---",
            "1..2",
            "1.4.25",
            "1.4.25-R",
            "1.4.25-R9361.",
        ] {
            assert!(!is_valid_muse_version(bad), "should reject {bad}");
        }
        assert!(is_valid_muse_version("1.4.25-R9361"));
        assert!(is_valid_muse_version("1.4.25-R9361.1"));
        std::fs::write(dir.join(".muse-version"), "../evil").unwrap();
        assert_eq!(resolve_native_muse_binary(&shim), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
