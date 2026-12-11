//! Release updates over the same GitHub feed the GPUI shell's updater
//! uses (`latest.json` from the newest GitHub Release, with the Releases
//! API as fallback). The shell owns startup checks and update UX; this
//! module serves on-demand check/download/install for the remote
//! companion and keeps the persisted install-attempt bookkeeping.
use crate::{AppHandle, State};
use std::{path::PathBuf, sync::Mutex, time::Duration};

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Preferences {
    automatic: bool,
    install_error: Option<String>,
    attempted_from: Option<String>,
    attempted_version: Option<String>,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            automatic: true,
            install_error: None,
            attempted_from: None,
            attempted_version: None,
        }
    }
}

impl Preferences {
    fn recover_install(&mut self, current: &str) {
        if self
            .attempted_from
            .as_deref()
            .is_some_and(|from| from != current)
        {
            self.attempted_from = None;
            self.attempted_version = None;
            self.install_error = None;
        } else if let Some(version) = &self.attempted_version {
            self.install_error.get_or_insert_with(|| format!(
                "The previous attempt to install Velum Code {version} did not finish. You can retry in Settings > Updates."
            ));
        }
    }
}

#[derive(Clone, Copy, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Idle,
    Checking,
    Current,
    Available,
    Downloading,
    Ready,
    Installing,
    Error,
}

#[derive(Clone, serde::Serialize)]
pub struct Status {
    revision: u64,
    supported: bool,
    automatic: bool,
    current_version: String,
    phase: Phase,
    version: Option<String>,
    downloaded: u64,
    total: Option<u64>,
    checked_at: Option<String>,
    error: Option<String>,
}

#[cfg(windows)]
struct Pending {
    version: String,
    installer_url: String,
    sha256: Option<String>,
    total: Option<u64>,
    bytes: Option<Vec<u8>>,
}

pub struct UpdateState {
    path: PathBuf,
    preferences: Mutex<Preferences>,
    status: Mutex<Status>,
    // This lock serializes checks, downloads and installation. Settings can
    // still change while network operations are in flight.
    #[cfg(windows)]
    pending: tokio::sync::Mutex<Option<Pending>>,
}

fn save_preferences(
    state: &UpdateState,
    change: impl FnOnce(&mut Preferences),
) -> Result<(), String> {
    let mut preferences = state
        .preferences
        .lock()
        .map_err(|_| "Update settings unavailable.")?;
    let mut next = preferences.clone();
    change(&mut next);
    crate::storage::write_json(&state.path, &next)?;
    *preferences = next;
    Ok(())
}

fn publish(app: &AppHandle, change: impl FnOnce(&mut Status)) -> Status {
    let state = app.state::<UpdateState>();
    let mut current = state
        .status
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    change(&mut current);
    current.revision += 1;
    let status = current.clone();
    // Emit under the lock so a late progress event cannot replace Ready.
    let _ = app.emit("app-update-status", &status);
    status
}

/// The running shell's version. The GPUI app stamps `VELUM_APP_VERSION`
/// before starting the backend; the crate version is only a fallback for
/// standalone backend use.
fn current_version() -> String {
    std::env::var("VELUM_APP_VERSION")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned())
}

pub fn setup(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let directory = crate::paths::config_dir_override().unwrap_or(app.path().app_config_dir()?);
    let path = directory.join("updates.json");
    let mut preferences: Preferences = std::fs::read(&path)
        .ok()
        .filter(|bytes| bytes.len() <= 4096)
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let current = current_version();
    preferences.recover_install(&current);
    if path.exists() {
        let _ = crate::storage::write_json(&path, &preferences);
    }
    let supported = cfg!(windows)
        && !cfg!(debug_assertions)
        && std::env::var_os("VELUM_ISOLATED_TEST").is_none();
    // The shell owns startup update checks now; the backend never gates
    // agent startup on an update install.
    app.state::<crate::runner::AgentState>()
        .set_startup_pending(false);
    app.manage(UpdateState {
        path,
        preferences: Mutex::new(preferences.clone()),
        status: Mutex::new(Status {
            revision: 0,
            supported,
            automatic: preferences.automatic,
            current_version: current,
            phase: if preferences.install_error.is_some() {
                Phase::Error
            } else {
                Phase::Idle
            },
            version: None,
            downloaded: 0,
            total: None,
            checked_at: None,
            error: preferences.install_error,
        }),
        #[cfg(windows)]
        pending: tokio::sync::Mutex::new(None),
    });
    Ok(())
}

fn require_supported(state: &UpdateState) -> Result<(), String> {
    if state
        .status
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .supported
    {
        Ok(())
    } else {
        Err("App updates are available in the installed Windows release.".into())
    }
}

pub fn updates_status(state: State<UpdateState>) -> Status {
    state
        .status
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// `(major, minor, patch)` from a `v1.2.3`-style string.
fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let raw = raw.trim().trim_start_matches(['v', 'V']);
    let core = raw.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    Some((
        parts.next()?.parse().ok()?,
        parts.next().unwrap_or("0").parse().ok()?,
        parts.next().unwrap_or("0").parse().ok()?,
    ))
}

#[cfg(windows)]
struct ReleaseFeed {
    version: String,
    installer_url: String,
    sha256: Option<String>,
    total: Option<u64>,
}

#[cfg(windows)]
const LATEST_JSON_URL: &str =
    "https://github.com/velumix/velum-code-2/releases/latest/download/latest.json";
#[cfg(windows)]
const RELEASES_API_URL: &str = "https://api.github.com/repos/velumix/velum-code-2/releases/latest";
#[cfg(windows)]
const RELEASES_DOWNLOAD_PREFIX: &str = "https://github.com/velumix/velum-code-2/releases/download/";

#[cfg(windows)]
fn fetch_feed(deadline: Duration) -> Result<ReleaseFeed, String> {
    let client = reqwest::blocking::Client::builder()
        .timeout(deadline)
        .user_agent(concat!("VelumCode/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| e.to_string())?;
    let fetch = |url: &str| -> Result<String, String> {
        let response = client
            .get(url)
            .header("Cache-Control", "no-cache")
            .send()
            .map_err(|e| e.to_string())?;
        if !response.status().is_success() {
            return Err(format!("GitHub responded {}", response.status()));
        }
        response.text().map_err(|e| e.to_string())
    };
    if let Ok(body) = fetch(LATEST_JSON_URL) {
        if let Some(feed) = parse_latest_manifest(&body) {
            return Ok(feed);
        }
    }
    let body =
        fetch(RELEASES_API_URL).map_err(|e| format!("Could not check GitHub for updates: {e}"))?;
    parse_releases_api(&body).ok_or_else(|| {
        "The GitHub update feed is not available yet. Try again after a release is published."
            .to_owned()
    })
}

#[cfg(windows)]
fn parse_latest_manifest(body: &str) -> Option<ReleaseFeed> {
    let json: serde_json::Value = serde_json::from_str(body).ok()?;
    let version = json.get("version")?.as_str()?.trim().to_owned();
    let win = json.get("windows_x64")?;
    let installer_url = win.get("installer_url")?.as_str()?.to_owned();
    if version.is_empty() || !installer_url.starts_with(RELEASES_DOWNLOAD_PREFIX) {
        return None;
    }
    Some(ReleaseFeed {
        version,
        installer_url,
        sha256: win
            .get("sha256")
            .and_then(|v| v.as_str())
            .map(str::to_owned),
        total: win.get("size_bytes").and_then(|v| v.as_u64()),
    })
}

#[cfg(windows)]
fn parse_releases_api(body: &str) -> Option<ReleaseFeed> {
    let json: serde_json::Value = serde_json::from_str(body).ok()?;
    let version = json
        .get("tag_name")?
        .as_str()?
        .trim()
        .trim_start_matches(['v', 'V'])
        .to_owned();
    let asset = json.get("assets")?.as_array()?.iter().find(|a| {
        a.get("name")
            .and_then(|n| n.as_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("VelumCodeGPUI-Setup.exe"))
    })?;
    let installer_url = asset.get("browser_download_url")?.as_str()?.to_owned();
    if version.is_empty() || !installer_url.starts_with(RELEASES_DOWNLOAD_PREFIX) {
        return None;
    }
    Some(ReleaseFeed {
        version,
        installer_url,
        sha256: None,
        total: asset.get("size").and_then(|v| v.as_u64()),
    })
}

#[cfg(windows)]
async fn check(app: &AppHandle, deadline: Duration) -> Result<Status, String> {
    let state = app.state::<UpdateState>();
    require_supported(&state)?;
    let mut pending = state
        .pending
        .try_lock()
        .map_err(|_| "An update operation is already in progress.")?;
    if pending
        .as_ref()
        .is_some_and(|update| update.bytes.is_some())
    {
        return Ok(state
            .status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone());
    }
    publish(app, |s| {
        s.phase = Phase::Checking;
        s.error = None;
    });
    let feed = crate::async_runtime::spawn_blocking(move || fetch_feed(deadline))
        .await
        .map_err(|e| e.to_string())?;
    let result = async {
        let feed = feed?;
        publish(app, |s| {
            s.checked_at = Some(chrono::Utc::now().to_rfc3339())
        });
        let current = current_version();
        let newer = match (parse_semver(&feed.version), parse_semver(&current)) {
            (Some(candidate), Some(installed)) => candidate > installed,
            _ => feed.version != current,
        };
        if !newer {
            *pending = None;
            return Ok(publish(app, |s| {
                s.phase = Phase::Current;
                s.version = None;
                s.downloaded = 0;
                s.total = None;
            }));
        }
        publish(app, |s| {
            s.phase = Phase::Available;
            s.version = Some(feed.version.clone());
            s.downloaded = 0;
            s.total = feed.total;
        });
        *pending = Some(Pending {
            version: feed.version,
            installer_url: feed.installer_url,
            sha256: feed.sha256,
            total: feed.total,
            bytes: None,
        });
        if state
            .status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .automatic
        {
            download(app, pending.as_mut().unwrap()).await
        } else {
            Ok(state
                .status
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone())
        }
    }
    .await;
    result.inspect_err(|error| {
        publish(app, |s| {
            s.phase = Phase::Error;
            s.error = Some(error.clone());
        });
    })
}

#[cfg(windows)]
async fn download(app: &AppHandle, pending: &mut Pending) -> Result<Status, String> {
    if pending.bytes.is_some() {
        return Ok(app
            .state::<UpdateState>()
            .status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone());
    }
    publish(app, |s| {
        s.phase = Phase::Downloading;
        s.error = None;
        s.downloaded = 0;
        s.total = pending.total;
    });
    let url = pending.installer_url.clone();
    let total = pending.total;
    let progress_app = app.clone();
    let fetched = crate::async_runtime::spawn_blocking(move || -> Result<Vec<u8>, String> {
        use std::io::Read;
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(5 * 60))
            .user_agent(concat!("VelumCode/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| e.to_string())?;
        let mut response = client
            .get(&url)
            .header("Cache-Control", "no-cache")
            .send()
            .map_err(|e| e.to_string())?;
        if !response.status().is_success() {
            return Err(format!("GitHub responded {}", response.status()));
        }
        let total = total.or(response.content_length());
        let mut bytes = Vec::with_capacity(total.unwrap_or(0) as usize);
        let mut buffer = [0_u8; 64 * 1024];
        let mut last_progress = std::time::Instant::now();
        loop {
            let read = response.read(&mut buffer).map_err(|e| e.to_string())?;
            if read == 0 {
                break;
            }
            bytes.extend_from_slice(&buffer[..read]);
            // Avoid flooding listeners on fast connections.
            if last_progress.elapsed() >= Duration::from_millis(250) {
                let downloaded = bytes.len() as u64;
                publish(&progress_app, |s| {
                    s.downloaded = downloaded;
                    s.total = total;
                });
                last_progress = std::time::Instant::now();
            }
        }
        Ok(bytes)
    })
    .await
    .map_err(|e| e.to_string())?;
    match fetched {
        Ok(bytes) => {
            if let Some(expected) = &pending.sha256 {
                use sha2::{Digest, Sha256};
                let actual = format!("{:x}", Sha256::digest(&bytes));
                if !actual.eq_ignore_ascii_case(expected) {
                    let message =
                        "Could not download or verify the update: SHA-256 mismatch.".to_owned();
                    publish(app, |s| {
                        s.phase = Phase::Error;
                        s.error = Some(message.clone());
                    });
                    return Err(message);
                }
            }
            let length = bytes.len() as u64;
            pending.bytes = Some(bytes);
            Ok(publish(app, |s| {
                s.phase = Phase::Ready;
                s.downloaded = length;
                s.total = Some(length);
            }))
        }
        Err(error) => {
            let message = format!("Could not download or verify the update: {error}");
            publish(app, |s| {
                s.phase = Phase::Error;
                s.error = Some(message.clone());
            });
            Err(message)
        }
    }
}

pub async fn updates_check(app: AppHandle) -> Result<Status, String> {
    #[cfg(windows)]
    return check(&app, Duration::from_secs(30)).await;
    #[cfg(not(windows))]
    {
        require_supported(&app.state::<UpdateState>())?;
        unreachable!()
    }
}

pub async fn updates_download(app: AppHandle) -> Result<Status, String> {
    let state = app.state::<UpdateState>();
    require_supported(&state)?;
    #[cfg(windows)]
    {
        let mut pending = state
            .pending
            .try_lock()
            .map_err(|_| "An update operation is already in progress.")?;
        download(&app, pending.as_mut().ok_or("Check for an update first.")?).await
    }
    #[cfg(not(windows))]
    unreachable!()
}

#[cfg(windows)]
async fn install(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<UpdateState>();
    require_supported(&state)?;
    let (version, bytes) = {
        let pending = state
            .pending
            .try_lock()
            .map_err(|_| "An update operation is already in progress.")?;
        let pending = pending.as_ref().ok_or("Download an update first.")?;
        let bytes = pending
            .bytes
            .clone()
            .ok_or("The update has not finished downloading.")?;
        (pending.version.clone(), bytes)
    };
    let agents = app.state::<crate::runner::AgentState>();
    agents.begin_update()?;
    let attempt = (|| -> Result<std::path::PathBuf, String> {
        crate::history::flush_before_update(app)
            .map_err(|error| format!("Could not save conversations before restarting: {error}"))?;
        let current = current_version();
        save_preferences(&state, |p| {
            p.install_error = None;
            p.attempted_from = Some(current);
            p.attempted_version = Some(version.clone());
        })
        .map_err(|error| format!("Could not save update settings before restarting: {error}"))?;
        let dir = crate::paths::config_dir_override()
            .unwrap_or(app.path().app_config_dir().map_err(|e| e.to_string())?)
            .join("updates");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let installer = dir.join(format!("VelumCodeGPUI-Setup-{version}.exe"));
        std::fs::write(&installer, &bytes).map_err(|e| e.to_string())?;
        Ok(installer)
    })();
    let installer = match attempt {
        Ok(path) => path,
        Err(error) => {
            agents.cancel_update();
            return Err(error);
        }
    };
    publish(app, |s| {
        s.phase = Phase::Installing;
        s.error = None;
    });
    // The installer waits for this process to exit, replaces the app,
    // and relaunches it. Clean up like a normal shutdown first.
    let pid = std::process::id().to_string();
    let mut cmd = std::process::Command::new(&installer);
    cmd.args(["/quiet", "/relaunch", "/waitpid", &pid]);
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW);
    }
    if let Err(error) = cmd.spawn() {
        agents.cancel_update();
        let message = format!("Could not start the update installer: {error}");
        publish(app, |s| {
            s.phase = Phase::Ready;
            s.error = Some(message.clone());
        });
        return Err(message);
    }
    crate::shutdown(app);
    std::process::exit(0);
}

pub async fn updates_install(app: AppHandle) -> Result<(), String> {
    #[cfg(windows)]
    return install(&app).await;
    #[cfg(not(windows))]
    {
        require_supported(&app.state::<UpdateState>())?;
        unreachable!()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_preferences_keep_automatic_updates_enabled() {
        let p: Preferences = serde_json::from_str(r#"{"automatic":true}"#).unwrap();
        assert!(p.automatic);
        let p: Preferences = serde_json::from_str(r#"{"automatic":false}"#).unwrap();
        assert!(!p.automatic);
    }

    #[test]
    fn failed_install_recovers_with_error_until_version_changes() {
        let mut p = Preferences {
            attempted_from: Some("2.21.0".into()),
            attempted_version: Some("2.22.0".into()),
            ..Preferences::default()
        };
        p.recover_install("2.21.0");
        assert!(p.install_error.is_some());
        p.recover_install("2.22.0");
        assert!(p.install_error.is_none());
        assert!(p.attempted_version.is_none());
        assert!(p.attempted_from.is_none());
    }

    #[test]
    fn semver_compare_orders_releases() {
        assert!(parse_semver("v2.23.0") > parse_semver("2.22.9"));
        assert!(parse_semver("2.22.0") == parse_semver("v2.22.0"));
        assert!(parse_semver("3.0.0-beta") > parse_semver("2.99.99"));
        assert_eq!(parse_semver("nightly"), None);
    }

    #[cfg(windows)]
    #[test]
    fn latest_manifest_requires_our_release_downloads() {
        let body = r#"{"version":"2.23.0","windows_x64":{"installer_url":"https://github.com/velumix/velum-code-2/releases/download/v2.23.0/VelumCodeGPUI-Setup.exe","sha256":"abc","size_bytes":42}}"#;
        let feed = parse_latest_manifest(body).unwrap();
        assert_eq!(feed.version, "2.23.0");
        assert_eq!(feed.total, Some(42));
        let hostile =
            r#"{"version":"9.9.9","windows_x64":{"installer_url":"https://example.com/evil.exe"}}"#;
        assert!(parse_latest_manifest(hostile).is_none());
    }
}
