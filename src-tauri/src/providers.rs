//! Provider identities are fixed; shell commands never come from the web client.
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq, Hash, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    #[default]
    Muse,
    Codex,
    Claude,
    Antigravity,
    Bonsai,
    OpenCode,
    SubQ,
    MiMo,
    SillyTavern,
}

impl Provider {
    /// Every provider, in picker display order.
    pub const ALL: [Provider; 9] = [
        Provider::Muse,
        Provider::Codex,
        Provider::Claude,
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

#[derive(Serialize)]
pub struct Info {
    id: Provider,
    name: &'static str,
    command: &'static str,
    installed: bool,
    setup_url: &'static str,
}
#[tauri::command]
pub fn provider_status() -> Vec<Info> {
    Provider::ALL
        .into_iter()
        .map(|id| Info {
            id,
            name: id.label(),
            command: id.command(),
            installed: id.resolve().is_some(),
            setup_url: id.setup_url(),
        })
        .collect()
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn codex_fresh_and_resumed_turns_receive_only_the_selected_write_root() {
        let prompt = std::env::temp_dir().join(format!("velum-argv-{}.txt", uuid::Uuid::new_v4()));
        std::fs::write(&prompt, "probe").unwrap();
        let workspace = Path::new(r"C:\projects\selected & quoted's project");
        for resume in ["", "62c2d305-9dd5-4c94-b4c0-667eb612f401"] {
            for yolo in [false, true] {
                let command = exec_command(
                    Provider::Codex,
                    Path::new("codex.exe"),
                    resume,
                    workspace,
                    &prompt,
                    yolo,
                    &Default::default(),
                )
                .unwrap();
                let args: Vec<_> = command
                    .get_args()
                    .map(|a| a.to_string_lossy().into_owned())
                    .collect();
                assert_eq!(command.get_current_dir(), Some(workspace));
                assert_eq!(args.first().map(String::as_str), Some("app-server"));
                let roots = args
                    .iter()
                    .find_map(|a| a.strip_prefix("sandbox_workspace_write.writable_roots="))
                    .unwrap();
                assert_eq!(
                    serde_json::from_str::<Vec<String>>(roots).unwrap(),
                    [workspace.display().to_string()]
                );
                assert!(args.contains(
                    &if yolo {
                        "sandbox_mode=\"danger-full-access\""
                    } else {
                        "sandbox_mode=\"workspace-write\""
                    }
                    .into()
                ));
                assert_eq!(args.contains(&"approval_policy=\"never\"".into()), yolo);
                assert!(!args.contains(&"exec".into()) && !args.contains(&"resume".into()));
            }
        }
        std::fs::remove_file(prompt).unwrap();
    }
    #[test]
    fn claude_builds_stream_json_and_resume_flags() {
        let prompt =
            std::env::temp_dir().join(format!("velum-claude-argv-{}.txt", uuid::Uuid::new_v4()));
        std::fs::write(&prompt, "probe").unwrap();
        let workspace = std::env::temp_dir();
        let opts = crate::provider_models::RunOptions {
            model: "sonnet".into(),
            reasoning: "high".into(),
        };
        let std_cmd = exec_command(
            Provider::Claude,
            Path::new("claude.exe"),
            "",
            &workspace,
            &prompt,
            false,
            &opts,
        )
        .unwrap();
        let std_args: Vec<_> = std_cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(std_args.contains(&"--print".into()));
        assert!(std_args.contains(&"--input-format".into()));
        assert!(std_args.contains(&"stream-json".into()));
        // Standard mode asks Velum, never auto-denies or bypasses prompts.
        let tool = std_args
            .iter()
            .position(|a| a == "--permission-prompt-tool")
            .expect("permission prompts go to the host");
        assert_eq!(std_args[tool + 1], "stdio");
        assert!(!std_args.contains(&"--permission-prompts".into()));
        assert!(!std_args.contains(&"--dangerously-skip-permissions".into()));
        assert!(!std_args.contains(&"--resume".into()));

        let yolo_cmd = exec_command(
            Provider::Claude,
            Path::new("claude.exe"),
            "62c2d305-9dd5-4c94-b4c0-667eb612f401",
            &workspace,
            &prompt,
            true,
            &opts,
        )
        .unwrap();
        let yolo_args: Vec<_> = yolo_cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(yolo_args.contains(&"--dangerously-skip-permissions".into()));
        assert!(!yolo_args.contains(&"--permission-prompt-tool".into()));
        assert!(yolo_args.contains(&"--resume".into()));
        assert!(yolo_args.contains(&"62c2d305-9dd5-4c94-b4c0-667eb612f401".into()));
        std::fs::remove_file(prompt).unwrap();
    }
    #[test]
    fn opencode_builds_run_json_with_model_and_session() {
        let prompt =
            std::env::temp_dir().join(format!("velum-oc-argv-{}.txt", uuid::Uuid::new_v4()));
        std::fs::write(&prompt, "probe").unwrap();
        let workspace = std::env::temp_dir();
        let opts = crate::provider_models::RunOptions {
            model: "opencode/big-pickle".into(),
            reasoning: String::new(),
        };
        let std_cmd = exec_command(
            Provider::OpenCode,
            Path::new("opencode.exe"),
            "",
            &workspace,
            &prompt,
            false,
            &opts,
        )
        .unwrap();
        let std_args: Vec<_> = std_cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(std_args.first().map(String::as_str), Some("run"));
        assert!(std_args.contains(&"--format".into()));
        assert!(std_args.contains(&"json".into()));
        let model_at = std_args
            .iter()
            .position(|a| a == "--model")
            .expect("--model expected");
        assert_eq!(std_args[model_at + 1], "opencode/big-pickle");
        assert!(!std_args.contains(&"--session".into()));
        assert!(!std_args.contains(&"--auto".into()));
        let yolo_cmd = exec_command(
            Provider::OpenCode,
            Path::new("opencode.exe"),
            "ses_fixture",
            &workspace,
            &prompt,
            true,
            &opts,
        )
        .unwrap();
        let yolo_args: Vec<_> = yolo_cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(yolo_args.contains(&"--auto".into()));
        let ses_at = yolo_args
            .iter()
            .position(|a| a == "--session")
            .expect("--session expected");
        assert_eq!(yolo_args[ses_at + 1], "ses_fixture");
        std::fs::remove_file(prompt).unwrap();
    }
    #[test]
    fn opencode_launch_carries_saved_subq_key() {
        let _key = crate::subq::with_test_key(Some("test-key-for-opencode-env"));
        let prompt =
            std::env::temp_dir().join(format!("velum-oc-env-{}.txt", uuid::Uuid::new_v4()));
        std::fs::write(&prompt, "probe").unwrap();
        let workspace = std::env::temp_dir();
        let opts = crate::provider_models::RunOptions {
            model: "subq/subq-savant-1.4".into(),
            reasoning: String::new(),
        };
        let cmd = exec_command(
            Provider::OpenCode,
            Path::new("opencode.exe"),
            "",
            &workspace,
            &prompt,
            false,
            &opts,
        )
        .unwrap();
        let envs: Vec<_> = cmd
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|v| v.to_string_lossy().into_owned()),
                )
            })
            .collect();
        assert!(envs.contains(&(
            "SUBQ_API_KEY".into(),
            Some("test-key-for-opencode-env".into())
        )));
        std::fs::remove_file(prompt).unwrap();
    }
    #[test]
    fn mimo_builds_run_json_with_model_session_and_yolo() {
        let prompt =
            std::env::temp_dir().join(format!("velum-mimo-argv-{}.txt", uuid::Uuid::new_v4()));
        std::fs::write(&prompt, "probe").unwrap();
        let workspace = std::env::temp_dir();
        let opts = crate::provider_models::RunOptions {
            model: "xiaomi/mimo-v2.6-pro".into(),
            reasoning: String::new(),
        };
        let args_for = |session: &str, yolo: bool| -> Vec<String> {
            exec_command(
                Provider::MiMo,
                Path::new("mimo.exe"),
                session,
                &workspace,
                &prompt,
                yolo,
                &opts,
            )
            .unwrap()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
        };
        let std_args = args_for("", false);
        assert_eq!(&std_args[..3], ["run", "--format", "json"]);
        let model_at = std_args.iter().position(|a| a == "--model").unwrap();
        assert_eq!(std_args[model_at + 1], "xiaomi/mimo-v2.6-pro");
        assert!(!std_args.contains(&"--session".into()));
        assert!(!std_args.contains(&"--dangerously-skip-permissions".into()));
        let yolo_args = args_for("ses_mimofixture", true);
        assert!(yolo_args.contains(&"--dangerously-skip-permissions".into()));
        assert!(!yolo_args.contains(&"--auto".into()));
        let ses_at = yolo_args.iter().position(|a| a == "--session").unwrap();
        assert_eq!(yolo_args[ses_at + 1], "ses_mimofixture");
        assert!(exec_command(
            Provider::MiMo,
            Path::new("mimo.exe"),
            "",
            &workspace,
            &prompt,
            false,
            &crate::provider_models::RunOptions {
                model: "xiaomi/mimo-v2.6-pro".into(),
                reasoning: "high".into(),
            },
        )
        .is_err());
        std::fs::remove_file(prompt).unwrap();
    }
    #[test]
    fn subq_builds_run_json_with_model_effort_and_session() {
        let prompt =
            std::env::temp_dir().join(format!("velum-subq-argv-{}.txt", uuid::Uuid::new_v4()));
        std::fs::write(&prompt, "probe").unwrap();
        let workspace = std::env::temp_dir();
        let opts = crate::provider_models::RunOptions {
            model: "subq-savant-1.4".into(),
            reasoning: "high".into(),
        };
        let cmd = exec_command(
            Provider::SubQ,
            Path::new("subq.ps1"),
            "ses_subqfixture",
            &workspace,
            &prompt,
            true,
            &opts,
        )
        .unwrap();
        let args: Vec<_> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        // Windows wraps .ps1 shims as `powershell -File <path>`; the bridge
        // args follow the script path.
        let run_at = args.iter().position(|a| a == "run").expect("run expected");
        assert_eq!(args[run_at + 1], "--format");
        assert_eq!(args[run_at + 2], "json");
        let model_at = args.iter().position(|a| a == "--model").expect("--model");
        assert_eq!(args[model_at + 1], "subq-savant-1.4");
        let effort_at = args.iter().position(|a| a == "--effort").expect("--effort");
        assert_eq!(args[effort_at + 1], "high");
        let ses_at = args
            .iter()
            .position(|a| a == "--session")
            .expect("--session");
        assert_eq!(args[ses_at + 1], "ses_subqfixture");
        assert!(!args.contains(&"--auto".into()));
        assert!(args
            .iter()
            .all(|a| !a.to_ascii_lowercase().contains("api_key")));
        std::fs::remove_file(prompt).unwrap();
    }
    #[test]
    fn sillytavern_builds_run_json_with_model_and_session() {
        let prompt =
            std::env::temp_dir().join(format!("velum-st-argv-{}.txt", uuid::Uuid::new_v4()));
        std::fs::write(&prompt, "probe").unwrap();
        let workspace = std::env::temp_dir();
        let opts = crate::provider_models::RunOptions {
            model: "current".into(),
            reasoning: String::new(),
        };
        let cmd = exec_command(
            Provider::SillyTavern,
            Path::new("sillytavern.ps1"),
            "ses_stfixture",
            &workspace,
            &prompt,
            true,
            &opts,
        )
        .unwrap();
        let args: Vec<_> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let run_at = args.iter().position(|a| a == "run").expect("run expected");
        assert_eq!(args[run_at + 1], "--format");
        assert_eq!(args[run_at + 2], "json");
        let model_at = args.iter().position(|a| a == "--model").expect("--model");
        assert_eq!(args[model_at + 1], "current");
        let ses_at = args
            .iter()
            .position(|a| a == "--session")
            .expect("--session");
        assert_eq!(args[ses_at + 1], "ses_stfixture");
        assert!(!args.contains(&"--auto".into()));
        std::fs::remove_file(prompt).unwrap();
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

    #[test]
    fn provider_setup_urls_and_cli_login_commands_are_valid() {
        for provider in Provider::ALL {
            let url = provider.setup_url();
            assert!(
                url.starts_with("https://") || url.starts_with("http://"),
                "{provider:?} setup_url should be http(s): {url}"
            );
            if let Some(cmd) = provider.login_cli_command() {
                assert!(
                    !cmd.trim().is_empty(),
                    "{provider:?} login_cli_command must not be blank"
                );
            }
        }
        assert_eq!(
            Provider::Claude.login_cli_command(),
            Some("claude auth login")
        );
        assert_eq!(Provider::Codex.login_cli_command(), Some("codex login"));
        assert_eq!(Provider::Codex.logout_cli_command(), Some("codex logout"));
        assert_eq!(Provider::Muse.logout_cli_command(), Some("muse logout"));
        assert_eq!(
            Provider::MiMo.logout_cli_command(),
            Some("mimo auth logout")
        );
        assert_eq!(Provider::SubQ.login_cli_command(), None);
        assert_eq!(Provider::SubQ.auth_kind_label(), "API Key");
        assert_eq!(Provider::Codex.auth_kind_label(), "ChatGPT OAuth");
        assert_eq!(Provider::Bonsai.auth_kind_label(), "Local Runtime");
    }
}
