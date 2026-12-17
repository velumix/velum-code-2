//! Use the installed client and an app-owned foreground Serve configuration.
//! Closing the window keeps it alive; Quit drops only VelumCode's listener.
use serde::Serialize;
use serde_json::Value;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

pub const HTTPS_PORT: u16 = 8443;

#[derive(Clone, Default, Serialize, Debug, PartialEq, Eq)]
pub struct Status {
    pub installed: bool,
    pub connected: bool,
    pub hostname: Option<String>,
    pub ip: Option<String>,
    pub tailnet: Option<String>,
    pub https_enabled: bool,
    pub auth_url: Option<String>,
    pub message: String,
}

pub fn executable() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let standard = PathBuf::from(
            std::env::var_os("ProgramFiles").unwrap_or_else(|| "C:\\Program Files".into()),
        )
        .join("Tailscale/tailscale.exe");
        if standard.is_file() {
            return Some(standard);
        }
    }
    if let Some(found) = std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path)
            .map(|dir| {
                dir.join(if cfg!(windows) {
                    "tailscale.exe"
                } else {
                    "tailscale"
                })
            })
            .find(|path| path.is_file())
    }) {
        return Some(found);
    }
    #[cfg(target_os = "macos")]
    {
        let macos_app = PathBuf::from("/Applications/Tailscale.app/Contents/MacOS/Tailscale");
        if macos_app.is_file() {
            return Some(macos_app);
        }
    }
    None
}

fn command() -> Result<Command, String> {
    let mut command =
        Command::new(executable().ok_or("Install Tailscale on this computer, then sign in.")?);
    command.kill_on_drop(true).stdin(Stdio::null());
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    Ok(command)
}

async fn json(args: &[&str]) -> Result<Value, String> {
    let output = tokio::time::timeout(Duration::from_secs(10), command()?.args(args).output())
        .await
        .map_err(|_| "Tailscale took too long to respond. Check that it is running.")?
        .map_err(|e| format!("Could not run Tailscale: {e}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr)
            .chars()
            .take(1600)
            .collect());
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|_| "Tailscale returned an unreadable status.".into())
}

fn first_tailscale_ipv4(ips: Option<&Vec<Value>>) -> Option<String> {
    ips?.iter().find_map(|entry| {
        let raw = entry.as_str()?.trim();
        let addr = raw.parse::<std::net::Ipv4Addr>().ok()?;
        (addr.octets()[0] == 100).then(|| addr.to_string())
    })
}

pub(crate) fn parse_status_json(value: &Value) -> Status {
    let backend_state = value["BackendState"].as_str().unwrap_or_default();
    let connected = backend_state == "Running";
    let hostname = value["Self"]["DNSName"]
        .as_str()
        .map(|s| s.trim().trim_end_matches('.').to_owned())
        .filter(|s| !s.is_empty());
    let ip = first_tailscale_ipv4(value["Self"]["TailscaleIPs"].as_array())
        .or_else(|| first_tailscale_ipv4(value["TailscaleIPs"].as_array()));
    let tailnet = value["CurrentTailnet"]["Name"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let https_enabled = value["CertDomains"].as_array().is_some_and(|domains| {
        domains
            .iter()
            .any(|d| d.as_str().is_some_and(|s| !s.trim().is_empty()))
    });
    let auth_url = if backend_state == "NeedsLogin" {
        value["AuthURL"]
            .as_str()
            .map(str::trim)
            .filter(|s| s.starts_with("https://") || s.starts_with("http://"))
            .map(str::to_owned)
    } else {
        None
    };
    let message = if connected {
        "Connected to your private network."
    } else if backend_state == "NeedsLogin" {
        "Sign in to Tailscale, then refresh."
    } else {
        "Open Tailscale and sign in, then refresh."
    }
    .into();
    Status {
        installed: true,
        connected,
        hostname,
        ip,
        tailnet,
        https_enabled,
        auth_url,
        message,
    }
}

pub async fn status() -> Status {
    if executable().is_none() {
        return Status {
            message: "Install Tailscale on your desktop and phone to get started.".into(),
            ..Status::default()
        };
    }
    match json(&["status", "--json", "--peers=false"]).await {
        Ok(value) => parse_status_json(&value),
        Err(message) => Status {
            installed: true,
            message,
            ..Status::default()
        },
    }
}

fn port_in_use(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.iter().any(|(key, value)| {
            key == &HTTPS_PORT.to_string()
                || key.ends_with(&format!(":{HTTPS_PORT}"))
                || port_in_use(value)
        }),
        Value::Array(items) => items.iter().any(port_in_use),
        _ => false,
    }
}

fn contains_proxy(value: &Value, target: &str) -> bool {
    match value {
        Value::Object(map) => {
            map.get("Proxy").and_then(Value::as_str) == Some(target)
                || map.values().any(|v| contains_proxy(v, target))
        }
        Value::Array(items) => items.iter().any(|v| contains_proxy(v, target)),
        _ => false,
    }
}

pub async fn start(port: u16) -> Result<Child, String> {
    let config = json(&["serve", "status", "--json"]).await?;
    if port_in_use(&config) {
        return Err("Tailscale port 8443 is already serving another app. Free that port before enabling VelumCode remote access; your existing routes were left untouched.".into());
    }
    let target = format!("http://127.0.0.1:{port}");
    let mut child = command()?
        .args(["serve", "--yes", "--https=8443", &target])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let output = Arc::new(Mutex::new(String::new()));
    if let Some(stdout) = child.stdout.take() {
        collect(stdout, output.clone());
    }
    if let Some(stderr) = child.stderr.take() {
        collect(stderr, output.clone());
    }
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        if child.try_wait().map_err(|e| e.to_string())?.is_some() {
            return Err(format!(
                "Tailscale Serve could not start. {}",
                output
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
            ));
        }
        if json(&["serve", "status", "--json"])
            .await
            .is_ok_and(|v| contains_proxy(&v, &target))
        {
            return Ok(child);
        }
    }
    let _ = child.kill().await;
    Err(format!(
        "Finish enabling HTTPS in Tailscale, then try again. {}",
        output
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    ))
}

fn collect<R: tokio::io::AsyncRead + Unpin + Send + 'static>(
    reader: R,
    output: Arc<Mutex<String>>,
) {
    crate::async_runtime::spawn(async move {
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_connected_status_with_full_diagnostics() {
        let payload = json!({
            "BackendState": "Running",
            "AuthURL": "https://login.tailscale.com/a/stale-ignored",
            "CertDomains": ["workstation.tail1234.ts.net"],
            "CurrentTailnet": {
                "Name": "alice@example.com",
                "MagicDNSSuffix": "tail1234.ts.net"
            },
            "Self": {
                "DNSName": "workstation.tail1234.ts.net.",
                "TailscaleIPs": ["fd7a:115c:a1e0::1234", "100.88.12.34"]
            }
        });
        let status = parse_status_json(&payload);
        assert!(status.installed);
        assert!(status.connected);
        assert_eq!(
            status.hostname.as_deref(),
            Some("workstation.tail1234.ts.net")
        );
        assert_eq!(status.ip.as_deref(), Some("100.88.12.34"));
        assert_eq!(status.tailnet.as_deref(), Some("alice@example.com"));
        assert!(status.https_enabled);
        assert_eq!(status.auth_url, None);
    }

    #[test]
    fn parse_needs_login_extracts_auth_url_and_top_level_ip_fallback() {
        let payload = json!({
            "BackendState": "NeedsLogin",
            "AuthURL": "https://login.tailscale.com/a/abc123def",
            "CertDomains": [],
            "TailscaleIPs": ["192.168.1.50", "100.64.5.9"],
            "Self": {
                "DNSName": "",
                "TailscaleIPs": []
            }
        });
        let status = parse_status_json(&payload);
        assert!(status.installed);
        assert!(!status.connected);
        assert_eq!(status.hostname, None);
        assert_eq!(status.ip.as_deref(), Some("100.64.5.9"));
        assert_eq!(status.tailnet, None);
        assert!(!status.https_enabled);
        assert_eq!(
            status.auth_url.as_deref(),
            Some("https://login.tailscale.com/a/abc123def")
        );
    }

    #[test]
    fn parse_stopped_ignores_auth_url_and_handles_missing_fields() {
        let payload = json!({
            "BackendState": "Stopped",
            "AuthURL": "https://login.tailscale.com/a/should-not-show",
            "Self": {
                "TailscaleIPs": ["fd7a:115c:a1e0::abcd"]
            }
        });
        let status = parse_status_json(&payload);
        assert!(status.installed);
        assert!(!status.connected);
        assert_eq!(status.hostname, None);
        assert_eq!(status.ip, None);
        assert_eq!(status.tailnet, None);
        assert!(!status.https_enabled);
        assert_eq!(status.auth_url, None);
    }

    #[test]
    fn parse_empty_cert_domains_and_blank_tailnet() {
        let payload = json!({
            "BackendState": "Running",
            "CertDomains": ["", "   "],
            "CurrentTailnet": { "Name": "   " },
            "Self": {
                "DNSName": "devbox.tail999.ts.net.",
                "TailscaleIPs": ["100.100.100.100", "100.64.0.1"]
            }
        });
        let status = parse_status_json(&payload);
        assert!(status.connected);
        assert!(!status.https_enabled);
        assert_eq!(status.tailnet, None);
        assert_eq!(status.ip.as_deref(), Some("100.100.100.100"));
        assert_eq!(status.hostname.as_deref(), Some("devbox.tail999.ts.net"));
    }
}
