//! App-managed encrypted HTTPS tunnel for connecting from anywhere (cellular or Wi-Fi)
//! without Tailscale, VPN accounts, firewall rules, or router port forwarding.
use serde::Serialize;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

#[cfg(windows)]
const DOWNLOAD_URL: &str =
    "https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-windows-amd64.exe";
const SUFFIX: &str = ".trycloudflare.com";

#[derive(Clone, Default, Serialize)]
pub struct Status {
    pub installed: bool,
    pub message: String,
}

pub fn managed_path() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("LOCALAPPDATA")
            .map(|dir| PathBuf::from(dir).join("Velum Code/bin/cloudflared.exe"))
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME").map(|dir| PathBuf::from(dir).join(".local/bin/cloudflared"))
    }
}

pub fn executable() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(managed) = managed_path() {
        candidates.push(managed);
    }
    #[cfg(windows)]
    {
        for key in ["ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(root) = std::env::var_os(key) {
                candidates.push(PathBuf::from(root).join("cloudflared/cloudflared.exe"));
            }
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        candidates.extend(std::env::split_paths(&path).map(|dir| {
            dir.join(if cfg!(windows) {
                "cloudflared.exe"
            } else {
                "cloudflared"
            })
        }));
    }
    candidates.into_iter().find(|path| path.is_file())
}

pub fn status() -> Status {
    let installed = executable().is_some();
    Status {
        installed,
        message: if installed {
            "Ready. Creates a private encrypted HTTPS link automatically."
        } else {
            "Ready. Velum Code will install the tunnel helper automatically on first use."
        }
        .into(),
    }
}

pub async fn ensure_executable() -> Result<PathBuf, String> {
    if let Some(path) = executable() {
        return Ok(path);
    }
    #[cfg(not(windows))]
    {
        Err(
            "Install `cloudflared` via your system package manager and ensure it is on PATH."
                .into(),
        )
    }
    #[cfg(windows)]
    {
        let dest =
            managed_path().ok_or("Could not determine the app directory for the tunnel helper.")?;
        tokio::task::spawn_blocking(move || -> Result<PathBuf, String> {
            use std::io::{Read, Write};
            const MAX_BYTES: u64 = 128 * 1024 * 1024;
            const MIN_BYTES: u64 = 1024 * 1024;
            let parent = dest.parent().ok_or("Invalid tunnel helper directory.")?;
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Could not create bin folder: {e}"))?;
            let policy = reqwest::redirect::Policy::custom(|attempt| {
                if attempt.previous().len() >= 5 {
                    return attempt.error("Too many redirects while downloading cloudflared.");
                }
                let url = attempt.url();
                let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
                let allowed = url.scheme() == "https"
                    && matches!(
                        host.as_str(),
                        "github.com"
                            | "objects.githubusercontent.com"
                            | "release-assets.githubusercontent.com"
                            | "github-releases.githubusercontent.com"
                    );
                if allowed {
                    attempt.follow()
                } else {
                    attempt
                        .error("Blocked redirect to untrusted host while downloading cloudflared.")
                }
            });
            let client = reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(120))
                .redirect(policy)
                .user_agent("VelumCode-Desktop/1.0")
                .build()
                .map_err(|e| format!("Could not initialize download client: {e}"))?;
            let response = client
                .get(DOWNLOAD_URL)
                .send()
                .map_err(|e| format!("Could not download the tunnel helper: {e}"))?;
            if !response.status().is_success() {
                return Err(format!(
                    "Tunnel helper download failed with HTTP {}.",
                    response.status()
                ));
            }
            let temp = dest.with_extension(format!("exe.{}.tmp", uuid::Uuid::new_v4()));
            let mut file = std::fs::File::create(&temp)
                .map_err(|e| format!("Could not create tunnel helper file: {e}"))?;
            let mut reader = response.take(MAX_BYTES + 1);
            let mut buf = [0u8; 64 * 1024];
            let mut total: u64 = 0;
            let mut header = [0u8; 2];
            loop {
                let n = match reader.read(&mut buf) {
                    Ok(n) => n,
                    Err(e) => {
                        drop(file);
                        let _ = std::fs::remove_file(&temp);
                        return Err(format!("Could not save tunnel helper: {e}"));
                    }
                };
                if n == 0 {
                    break;
                }
                if total < 2 {
                    let offset = total as usize;
                    let take = n.min(2 - offset);
                    header[offset..offset + take].copy_from_slice(&buf[..take]);
                }
                total += n as u64;
                if total > MAX_BYTES {
                    drop(file);
                    let _ = std::fs::remove_file(&temp);
                    return Err("Tunnel helper download exceeded 128 MiB safety limit.".into());
                }
                if let Err(e) = file.write_all(&buf[..n]) {
                    drop(file);
                    let _ = std::fs::remove_file(&temp);
                    return Err(format!("Could not save tunnel helper: {e}"));
                }
            }
            drop(file);
            if total < MIN_BYTES || header != *b"MZ" {
                let _ = std::fs::remove_file(&temp);
                return Err("Downloaded tunnel helper was invalid or truncated.".into());
            }
            if let Err(e) = std::fs::rename(&temp, &dest) {
                let _ = std::fs::remove_file(&temp);
                return Err(format!("Could not finalize tunnel helper: {e}"));
            }
            Ok(dest)
        })
        .await
        .map_err(|e| format!("Tunnel helper setup failed: {e}"))?
    }
}

fn valid_hostname(host: &str) -> bool {
    let Some(label) = host.strip_suffix(SUFFIX) else {
        return false;
    };
    !label.is_empty()
        && label.len() <= 63
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub fn extract_origin(line: &str) -> Option<String> {
    let mut rest = line;
    while let Some(idx) = rest.find("https://") {
        let candidate = &rest[idx + 8..];
        let end = candidate
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '-'))
            .unwrap_or(candidate.len());
        let host = candidate[..end].to_ascii_lowercase();
        if valid_hostname(&host) {
            return Some(format!("https://{host}"));
        }
        rest = &candidate[end..];
    }
    None
}

pub async fn start(port: u16) -> Result<(Child, String), String> {
    let bin = ensure_executable().await?;
    let target = format!("http://127.0.0.1:{port}");
    let mut command = Command::new(&bin);
    command
        .args([
            "tunnel",
            "--no-autoupdate",
            "--protocol",
            "http2",
            "--url",
            &target,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    let mut child = command
        .spawn()
        .map_err(|e| format!("Could not start the Anywhere tunnel: {e}"))?;

    let found = Arc::new(Mutex::new(None::<String>));
    let registered = Arc::new(AtomicBool::new(false));
    let output = Arc::new(Mutex::new(String::new()));
    if let Some(stdout) = child.stdout.take() {
        watch_stream(stdout, found.clone(), registered.clone(), output.clone());
    }
    if let Some(stderr) = child.stderr.take() {
        watch_stream(stderr, found.clone(), registered.clone(), output.clone());
    }

    let mut found_at: Option<Instant> = None;
    for _ in 0..80 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let origin = found
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(origin) = origin {
            let since_found = found_at.get_or_insert_with(Instant::now).elapsed();
            if registered.load(Ordering::Relaxed) || since_found >= Duration::from_secs(6) {
                // Allow Cloudflare edge DNS for the new *.trycloudflare.com record to
                // propagate before the phone queries it, avoiding negative NXDOMAIN caching.
                tokio::time::sleep(Duration::from_secs(5)).await;
                if child.try_wait().map_err(|e| e.to_string())?.is_some() {
                    let log = output
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .trim()
                        .to_owned();
                    return Err(if log.is_empty() {
                        "The Anywhere tunnel stopped before becoming ready. Check your internet connection and try again.".into()
                    } else {
                        format!("The Anywhere tunnel stopped before becoming ready. {log}")
                    });
                }
                return Ok((child, origin));
            }
        }
        if child.try_wait().map_err(|e| e.to_string())?.is_some() {
            let log = output
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .trim()
                .to_owned();
            return Err(if log.is_empty() {
                "The Anywhere tunnel stopped before creating a link. Check your internet connection and try again.".into()
            } else {
                format!("The Anywhere tunnel could not start. {log}")
            });
        }
    }
    let _ = child.kill().await;
    Err(
        "Timed out creating an Anywhere tunnel link. Check your internet connection and try again."
            .into(),
    )
}

fn watch_stream<R: tokio::io::AsyncRead + Unpin + Send + 'static>(
    reader: R,
    found: Arc<Mutex<Option<String>>>,
    registered: Arc<AtomicBool>,
    output: Arc<Mutex<String>>,
) {
    crate::async_runtime::spawn(async move {
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if found
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .is_none()
            {
                if let Some(origin) = extract_origin(&line) {
                    *found
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(origin);
                }
            }
            if line.contains("Registered tunnel connection") {
                registered.store(true, Ordering::Relaxed);
            }
            let mut text = output
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if text.len() < 4096 {
                text.push_str(&line);
                text.push('\n');
            }
        }
    });
}
