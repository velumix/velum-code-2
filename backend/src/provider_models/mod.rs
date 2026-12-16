//! Read model capabilities from installed CLIs without starting an agent turn.
use crate::providers::Provider;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Read, Write},
    process::{ChildStdin, Command, Stdio},
    sync::{mpsc, LazyLock, Mutex},
    time::{Duration, Instant},
};

const EFFORTS: &[&str] = &[
    "none",
    "minimal",
    "low",
    "medium",
    "high",
    "xhigh",
    "max",
    "ultra",
    "persistent",
];
#[derive(Clone, Default, Deserialize, Serialize, Debug, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct RunOptions {
    pub model: String,
    pub reasoning: String,
}
impl RunOptions {
    pub fn validate(&self, provider: Provider) -> Result<(), String> {
        if self.model.len() > 200
            || self.model.starts_with('-')
            || !self
                .model
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._/:@+".contains(&b))
        {
            return Err(
                "Use a model ID containing letters, numbers, dots, dashes, underscores or slashes."
                    .into(),
            );
        }
        if !self.reasoning.is_empty()
            && (!EFFORTS.contains(&self.reasoning.as_str())
                || (provider == Provider::Antigravity
                    && !["low", "medium", "high", "xhigh", "max"].contains(&self.reasoning.as_str()))
                || (provider == Provider::Claude
                    && !["low", "medium", "high", "xhigh", "max"]
                        .contains(&self.reasoning.as_str()))
                // Savant always reasons; only low/high/max are accepted.
                || (provider == Provider::SubQ
                    && !["low", "high", "max"].contains(&self.reasoning.as_str()))
                || (provider == Provider::Bonsai
                    && !["none", "low", "medium", "xhigh"].contains(&self.reasoning.as_str()))
                // OpenCode, MiMo and SillyTavern select depth by model/backend, not by effort flag.
                || matches!(provider, Provider::OpenCode | Provider::MiMo | Provider::SillyTavern))
        {
            return Err("This provider does not support that reasoning level.".into());
        }
        if !self.reasoning.is_empty() {
            if let Some((_, catalog)) = CATALOGS
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .get(&provider)
            {
                if let Some(model) = catalog.models.iter().find(|m| m.id == self.model) {
                    if !model.efforts.contains(&self.reasoning) {
                        return Err("That reasoning level is unavailable for this model. Choose a supported level.".into());
                    }
                }
            }
        }
        Ok(())
    }
    pub fn args(&self, provider: Provider) -> Vec<String> {
        let mut args = vec![];
        if !self.model.is_empty() {
            args.extend(["--model".into(), self.model.clone()]);
        }
        if !self.reasoning.is_empty() {
            args.extend::<Vec<String>>(match provider {
                Provider::Muse => ["--reasoning-effort".into(), self.reasoning.clone()].to_vec(),
                Provider::Codex => [
                    "-c".into(),
                    // TOML literal quotes survive Windows PowerShell and .cmd shims.
                    format!("model_reasoning_effort='{}'", self.reasoning),
                ]
                .to_vec(),
                Provider::Antigravity | Provider::Claude | Provider::Bonsai => {
                    ["--effort".into(), self.reasoning.clone()].to_vec()
                }
                Provider::Hermes => ["--reasoning".into(), self.reasoning.clone()].to_vec(),
                // Unreachable: validate() rejects OpenCode/MiMo/SillyTavern reasoning.
                Provider::OpenCode | Provider::MiMo | Provider::SillyTavern => vec![],
                Provider::SubQ => ["--effort".into(), self.reasoning.clone()].to_vec(),
            });
        }
        args
    }
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct ServiceTier {
    pub id: String,
    pub label: String,
    pub description: String,
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Model {
    pub id: String,
    pub label: String,
    pub description: String,
    pub efforts: Vec<String>,
    pub default_effort: String,
    pub is_default: bool,
    /// Input modalities the model accepts (`text`, `image`, `audio`).
    #[serde(default)]
    pub input_modalities: Vec<String>,
    /// Priority/service tiers the model offers (Codex `Fast`, …).
    #[serde(default)]
    pub service_tiers: Vec<ServiceTier>,
    #[serde(default)]
    pub default_service_tier: String,
    /// Provider-declared specialty tag (`modelSpecialty`), when any.
    #[serde(default)]
    pub specialty: String,
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Catalog {
    pub models: Vec<Model>,
    pub notice: Option<String>,
    pub defaults: RunOptions,
}
static CATALOGS: LazyLock<Mutex<HashMap<Provider, (Instant, Catalog)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

// Every discovery process is bounded and reaped, including shim descendants.
struct Process(crate::child_process::Child);
fn command_path(path: &std::path::Path) -> Command {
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
    cmd.current_dir(crate::pty::home_dir())
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd
}
fn command(provider: Provider) -> Result<Command, String> {
    let path = provider.resolve().ok_or_else(|| provider.missing())?;
    Ok(command_path(&path))
}
struct Rpc {
    _process: Process,
    input: ChildStdin,
    output: mpsc::Receiver<Value>,
    deadline: Instant,
}
impl Rpc {
    fn start(provider: Provider) -> Result<Self, String> {
        let mut cmd = command(provider)?;
        cmd.args(if provider == Provider::Muse {
            vec!["serve", "--no-session-log"]
        } else {
            vec!["app-server", "--stdio"]
        });
        let mut process = Process(
            crate::child_process::Child::spawn(&mut cmd)
                .map_err(|_| "Could not start model discovery.")?,
        );
        let input = process
            .0
            .stdin
            .take()
            .ok_or("Model discovery input unavailable.")?;
        let out = process
            .0
            .stdout
            .take()
            .ok_or("Model discovery output unavailable.")?;
        let (tx, output) = mpsc::channel();
        std::thread::spawn(move || {
            // Enforce a total bound as well as a line bound for unknown CLI builds.
            for line in BufReader::new(out.take(2 * 1024 * 1024))
                .lines()
                .take(2000)
                .map_while(Result::ok)
            {
                if line.len() > 1024 * 1024 {
                    break;
                }
                if let Ok(value) = serde_json::from_str(&line) {
                    if tx.send(value).is_err() {
                        break;
                    }
                }
            }
        });
        let mut rpc = Self {
            _process: process,
            input,
            output,
            deadline: Instant::now() + Duration::from_secs(20),
        };
        rpc.request(0, "initialize", json!({"clientInfo":{"name":"velum_code","title":"Velum Code","version":env!("CARGO_PKG_VERSION")}}))?;
        rpc.send(json!({"jsonrpc":"2.0", "method":"initialized", "params":{}}))?;
        Ok(rpc)
    }
    fn send(&mut self, value: Value) -> Result<(), String> {
        writeln!(self.input, "{value}")
            .and_then(|_| self.input.flush())
            .map_err(|_| "Model discovery ended unexpectedly.".into())
    }
    fn request(&mut self, id: u32, method: &str, params: Value) -> Result<Value, String> {
        self.send(json!({"jsonrpc":"2.0", "id":id,"method":method,"params":params}))?;
        loop {
            let timeout = self.deadline.saturating_duration_since(Instant::now());
            let value = self.output.recv_timeout(timeout).map_err(|_| {
                "Could not load models. Check the CLI installation and sign-in, then refresh."
            })?;
            if value["id"] == id {
                if value.get("error").is_some() {
                    return Err("This CLI could not list its models. Update or sign in to the CLI, then refresh.".into());
                }
                return Ok(value["result"].clone());
            }
        }
    }
}

pub fn invalidate(provider: Provider) {
    CATALOGS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(&provider);
}
pub fn catalog(provider: Provider, refresh: bool) -> Catalog {
    if !refresh {
        if let Some((time, catalog)) = CATALOGS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&provider)
        {
            if time.elapsed() < Duration::from_secs(300) {
                return catalog.clone();
            }
        }
    }
    match discover(provider) {
        Ok(catalog) => {
            CATALOGS
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(provider, (Instant::now(), catalog.clone()));
            catalog
        }
        Err(notice) => Catalog {
            models: vec![],
            notice: Some(notice),
            defaults: RunOptions::default(),
        },
    }
}

#[derive(Clone, Serialize)]
pub struct Warmup {
    pub installed: bool,
    pub version: Option<String>,
    pub catalog_models: usize,
    pub catalog_notice: Option<String>,
    pub elapsed_ms: u64,
}

/// First stdout line of `program args`, or `None` when the binary is missing,
/// exits nonzero, or outlives `timeout`. The caller owns the process tree and
/// polls stdout itself; every return reaps the child and closes its job.
fn cli_first_line(program: &std::path::Path, args: &[&str], timeout: Duration) -> Option<String> {
    let mut command = command_path(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = crate::child_process::Child::spawn(&mut command).ok()?;
    let stdout = child.stdout.take()?;
    let mut output = crate::child_process::Output::new(stdout, None).ok()?;
    let deadline = Instant::now() + timeout;
    let mut first = None;
    loop {
        if Instant::now() >= deadline {
            return None;
        }
        let batch = output.poll().ok()?;
        if first.is_none() {
            first = batch
                .stdout
                .first()
                .map(|line| line.chars().take(200).collect::<String>());
        }
        if let Some(status) = child.try_wait().ok()? {
            if !status.success() {
                return None;
            }
            if first.is_some() || output.closed() {
                return first.filter(|line| !line.trim().is_empty());
            }
        }
        if !batch.activity {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// Prove the CLI launches and prefill the model catalog cache at startup.
/// Advisory only: every turn still validates and every exec still pays the
/// provider's own connection cost (a persistent host is the follow-up).
pub fn warmup(provider: Provider) -> Warmup {
    let started = Instant::now();
    let path = provider.resolve();
    let version = path
        .as_deref()
        .and_then(|path| cli_first_line(path, &["--version"], Duration::from_secs(30)));
    let found = if version.is_some() {
        catalog(provider, false)
    } else {
        Catalog {
            notice: Some(
                "The CLI did not answer its version check. Check the Terminal view, then refresh."
                    .into(),
            ),
            ..Default::default()
        }
    };
    Warmup {
        installed: path.is_some(),
        version,
        catalog_models: found.models.len(),
        catalog_notice: found.notice,
        elapsed_ms: started.elapsed().as_millis().min(u64::MAX as u128) as u64,
    }
}

mod discovery;
use discovery::*;
