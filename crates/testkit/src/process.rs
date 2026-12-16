use crate::env::TestEnv;
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Captured outcome of a black-box CLI or binary invocation.
#[derive(Clone, Debug)]
pub struct CommandOutcome {
    pub program: String,
    pub args: Vec<String>,
    pub exit_code: Option<i32>,
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
    pub duration: Duration,
}

impl CommandOutcome {
    pub fn assert_success(&self) -> Result<&Self, String> {
        if self.success {
            Ok(self)
        } else {
            Err(format!(
                "command `{} {}` failed (exit {:?}):\nstdout:\n{}\nstderr:\n{}",
                self.program,
                self.args.join(" "),
                self.exit_code,
                self.stdout.trim(),
                self.stderr.trim()
            ))
        }
    }

    pub fn json(&self) -> Result<Value, String> {
        serde_json::from_str(self.stdout.trim()).map_err(|e| {
            format!(
                "expected JSON stdout from `{} {}`, got parse error: {e}\nstdout:\n{}\nstderr:\n{}",
                self.program,
                self.args.join(" "),
                self.stdout,
                self.stderr
            )
        })
    }
}

/// Reusable black-box binary probe bound to an isolated [`TestEnv`].
pub struct ProcessProbe {
    bin: PathBuf,
    cwd: PathBuf,
    envs: Vec<(String, String)>,
    removed_envs: Vec<String>,
}

impl ProcessProbe {
    pub fn new(bin: impl AsRef<Path>, env: &TestEnv) -> Self {
        Self {
            bin: bin.as_ref().to_path_buf(),
            cwd: env.workspace().to_path_buf(),
            envs: env.isolated_app_env(),
            // Strip live parent-session MCP bridge variables so black-box probes
            // stay strictly hermetic even when run inside a Velum agent turn.
            removed_envs: vec!["VELUM_TOOL_URL".into(), "VELUM_TOOL_TOKEN".into()],
        }
    }

    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        let key = key.into();
        self.removed_envs.retain(|k| k != &key);
        self.envs.push((key, value.into()));
        self
    }

    pub fn run(&self, args: &[&str]) -> Result<CommandOutcome, String> {
        let started = Instant::now();
        let mut cmd = Command::new(&self.bin);
        cmd.current_dir(&self.cwd)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for k in &self.removed_envs {
            cmd.env_remove(k);
        }
        for (k, v) in &self.envs {
            cmd.env(k, v);
        }
        #[cfg(windows)]
        {
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let out = cmd
            .output()
            .map_err(|e| format!("failed spawning {}: {e}", self.bin.display()))?;
        Ok(CommandOutcome {
            program: self.bin.display().to_string(),
            args: args.iter().map(|s| (*s).to_owned()).collect(),
            exit_code: out.status.code(),
            success: out.status.success(),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            duration: started.elapsed(),
        })
    }

    /// Spawns a line-delimited JSON-RPC stdio session (e.g. `--velum-tool-stdio`).
    pub fn spawn_mcp_stdio(&self, args: &[&str]) -> Result<McpStdioSession, String> {
        let mut cmd = Command::new(&self.bin);
        cmd.current_dir(&self.cwd)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for k in &self.removed_envs {
            cmd.env_remove(k);
        }
        for (k, v) in &self.envs {
            cmd.env(k, v);
        }
        #[cfg(windows)]
        {
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("failed spawning MCP process {}: {e}", self.bin.display()))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "MCP child missing stdin pipe".to_owned())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "MCP child missing stdout pipe".to_owned())?;
        Ok(McpStdioSession::from_parts(child, stdin, stdout))
    }
}

/// Interactive line-framed JSON-RPC client for testing MCP stdio adapters with
/// strict per-request timeouts and guaranteed child teardown on drop.
pub struct McpStdioSession {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: mpsc::Receiver<Result<String, String>>,
}

impl McpStdioSession {
    fn from_parts(child: Child, stdin: ChildStdin, stdout: ChildStdout) -> Self {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) => break,
                    Ok(_) => {
                        if tx.send(Ok(line)).is_err() {
                            break;
                        }
                    }
                    Err(err) => {
                        let _ = tx.send(Err(err.to_string()));
                        break;
                    }
                }
            }
        });
        Self {
            child,
            stdin: Some(stdin),
            rx,
        }
    }

    pub fn request(&mut self, payload: &Value, timeout: Duration) -> Result<Value, String> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| "MCP stdin already closed".to_owned())?;
        writeln!(stdin, "{payload}").map_err(|e| format!("failed writing MCP request: {e}"))?;
        stdin
            .flush()
            .map_err(|e| format!("failed flushing MCP request: {e}"))?;
        let line = self
            .rx
            .recv_timeout(timeout)
            .map_err(|e| format!("timed out waiting for MCP response ({e})"))??;
        serde_json::from_str(line.trim())
            .map_err(|e| format!("invalid JSON from MCP stdio server: {e}\nline: {line}"))
    }

    /// Closes stdin and verifies the stdio adapter exits cleanly within `timeout`.
    pub fn close_and_wait(mut self, timeout: Duration) -> Result<(), String> {
        self.stdin.take();
        let deadline = Instant::now() + timeout;
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => {
                    if status.success() {
                        return Ok(());
                    }
                    return Err(format!("MCP stdio server exited with status {status}"));
                }
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = self.child.kill();
                        return Err("MCP stdio server did not exit after stdin EOF".into());
                    }
                    std::thread::sleep(Duration::from_millis(15));
                }
                Err(e) => return Err(format!("failed polling MCP stdio server: {e}")),
            }
        }
    }
}

impl Drop for McpStdioSession {
    fn drop(&mut self) {
        self.stdin.take();
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}
