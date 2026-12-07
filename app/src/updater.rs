//! GitHub Releases auto-updater for VelumCode 2.0 (GPUI).
//!
//! Checks `velumix/velum-code-2` latest releases (`latest.json` manifest first,
//! falling back to the GitHub Releases REST API), compares semver against
//! `CARGO_PKG_VERSION`, downloads `VelumCodeGPUI-Setup.exe` over HTTPS,
//! verifies its SHA-256 digest, and launches `/quiet /relaunch` for seamless
//! in-place upgrades.

use anyhow::{anyhow, bail, Context, Result};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const REPO_SLUG: &str = "velumix/velum-code-2";
pub const LATEST_MANIFEST_URL: &str =
    "https://github.com/velumix/velum-code-2/releases/latest/download/latest.json";
pub const LATEST_RELEASE_API_URL: &str =
    "https://api.github.com/repos/velumix/velum-code-2/releases/latest";
pub const RELEASES_PAGE_URL: &str = "https://github.com/velumix/velum-code-2/releases";
const INSTALLER_ASSET_NAME: &str = "VelumCodeGPUI-Setup.exe";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub version: String,
    pub tag: String,
    pub notes: String,
    pub release_url: String,
    pub installer_url: String,
    pub sha256: Option<String>,
    pub size_bytes: Option<u64>,
    pub published_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateCheckResult {
    UpToDate {
        current: String,
        latest: Option<String>,
    },
    Available(ReleaseInfo),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateState {
    Idle,
    Checking,
    UpToDate { latest: Option<String> },
    Available(ReleaseInfo),
    Downloading { version: String },
    Installing { version: String },
    Error(String),
}

/// Parses a semver string (`v2.1.3`, `2.1.3`, `2.1.3-beta.1`) into
/// `(major, minor, patch, pre_release)`.
pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64, Option<String>)> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let without_build = trimmed.split('+').next().unwrap_or(trimmed);
    let (core, pre) = match without_build.split_once('-') {
        Some((c, p)) if !p.is_empty() => (c, Some(p.to_owned())),
        _ => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch, pre))
}

/// Returns true when `candidate` is strictly newer than `current`.
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    let (Some((c_maj, c_min, c_pat, c_pre)), Some((n_maj, n_min, n_pat, n_pre))) =
        (parse_semver(current), parse_semver(candidate))
    else {
        return false;
    };
    match (n_maj, n_min, n_pat).cmp(&(c_maj, c_min, c_pat)) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => match (c_pre, n_pre) {
            // Stable release is newer than a pre-release of the same version.
            (Some(_), None) => true,
            (None, Some(_)) | (None, None) => false,
            (Some(c), Some(n)) => n > c,
        },
    }
}

/// Parses our CI-generated `latest.json` release manifest.
pub fn parse_latest_manifest(body: &str) -> Option<ReleaseInfo> {
    let json: serde_json::Value = serde_json::from_str(body).ok()?;
    let version = json
        .get("version")
        .and_then(serde_json::Value::as_str)?
        .trim()
        .trim_start_matches(['v', 'V'])
        .to_owned();
    if version.is_empty() {
        return None;
    }
    let tag = json
        .get("tag")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("v{version}"));
    let win = json.get("windows_x64").or_else(|| json.get("windows"))?;
    let installer_url = win
        .get("installer_url")
        .or_else(|| win.get("url"))
        .and_then(serde_json::Value::as_str)?
        .trim()
        .to_owned();
    if !is_allowed_download_url(&installer_url) {
        return None;
    }
    let sha256 = win
        .get("sha256")
        .and_then(serde_json::Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()));
    let size_bytes = win.get("size_bytes").and_then(serde_json::Value::as_u64);
    let notes = json
        .get("notes")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let release_url = json
        .get("release_url")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{RELEASES_PAGE_URL}/tag/{tag}"));
    let published_at = json
        .get("published_at")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);

    Some(ReleaseInfo {
        version,
        tag,
        notes,
        release_url,
        installer_url,
        sha256,
        size_bytes,
        published_at,
    })
}

/// Parses a standard GitHub Releases REST API response (`/releases/latest`)
/// as a fallback if `latest.json` is not present on a release.
pub fn parse_github_release_api(body: &str) -> Option<(ReleaseInfo, Option<String>)> {
    let json: serde_json::Value = serde_json::from_str(body).ok()?;
    if json
        .get("draft")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
    {
        return None;
    }
    let tag = json
        .get("tag_name")
        .and_then(serde_json::Value::as_str)?
        .trim()
        .to_owned();
    let version = tag.trim_start_matches(['v', 'V']).to_owned();
    if version.is_empty() {
        return None;
    }
    let assets = json.get("assets").and_then(serde_json::Value::as_array)?;
    let installer = assets.iter().find(|a| {
        a.get("name")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|n| {
                n.eq_ignore_ascii_case(INSTALLER_ASSET_NAME)
                    || (n.to_ascii_lowercase().contains("setup")
                        && n.to_ascii_lowercase().ends_with(".exe"))
            })
    })?;
    let installer_url = installer
        .get("browser_download_url")
        .and_then(serde_json::Value::as_str)?
        .trim()
        .to_owned();
    if !is_allowed_download_url(&installer_url) {
        return None;
    }
    let size_bytes = installer.get("size").and_then(serde_json::Value::as_u64);
    let sha_asset_url = assets
        .iter()
        .find(|a| {
            a.get("name")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|n| {
                    let lower = n.to_ascii_lowercase();
                    lower.ends_with(".sha256") || lower == "sha256sums.txt"
                })
        })
        .and_then(|a| a.get("browser_download_url"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .filter(|u| is_allowed_download_url(u));

    let notes = json
        .get("body")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let release_url = json
        .get("html_url")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{RELEASES_PAGE_URL}/tag/{tag}"));
    let published_at = json
        .get("published_at")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);

    Some((
        ReleaseInfo {
            version,
            tag,
            notes,
            release_url,
            installer_url,
            sha256: None,
            size_bytes,
            published_at,
        },
        sha_asset_url,
    ))
}

/// Validates that an installer/manifest download URL uses HTTPS on GitHub hosts.
pub fn is_allowed_download_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split('/').next().unwrap_or("");
    matches!(
        host,
        "github.com"
            | "api.github.com"
            | "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
            | "github-releases.githubusercontent.com"
    )
}

fn parse_sha256_text(text: &str) -> Option<String> {
    for line in text.lines() {
        let token = line.split_whitespace().next().unwrap_or("");
        if token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(token.to_ascii_lowercase());
        }
    }
    None
}

fn http_client(timeout_secs: u64) -> Result<reqwest::blocking::Client> {
    reqwest::blocking::Client::builder()
        .user_agent(format!("velum-code-2/{CURRENT_VERSION}"))
        .timeout(Duration::from_secs(timeout_secs))
        .build()
        .context("build HTTP client")
}

/// Checks GitHub Releases for a newer version of VelumCode 2.0 (blocking).
pub fn check_for_updates() -> UpdateCheckResult {
    let client = match http_client(15) {
        Ok(c) => c,
        Err(e) => return UpdateCheckResult::Failed(e.to_string()),
    };

    // Fast path: static `latest.json` asset (not subject to GitHub API rate limits).
    if let Ok(resp) = client.get(LATEST_MANIFEST_URL).send() {
        if resp.status().is_success() {
            if let Ok(body) = resp.text() {
                if let Some(info) = parse_latest_manifest(&body) {
                    return classify_release(info);
                }
            }
        }
    }

    // Fallback: GitHub REST API `/releases/latest`.
    let resp = match client
        .get(LATEST_RELEASE_API_URL)
        .header("Accept", "application/vnd.github+json")
        .send()
    {
        Ok(r) => r,
        Err(e) => return UpdateCheckResult::Failed(format!("Could not reach GitHub: {e}")),
    };

    if resp.status().as_u16() == 404 {
        return UpdateCheckResult::UpToDate {
            current: CURRENT_VERSION.to_owned(),
            latest: None,
        };
    }
    if !resp.status().is_success() {
        return UpdateCheckResult::Failed(format!(
            "GitHub release check returned HTTP {}",
            resp.status().as_u16()
        ));
    }

    let body = match resp.text() {
        Ok(b) => b,
        Err(e) => return UpdateCheckResult::Failed(format!("Failed reading release info: {e}")),
    };

    let Some((mut info, sha_url)) = parse_github_release_api(&body) else {
        return UpdateCheckResult::UpToDate {
            current: CURRENT_VERSION.to_owned(),
            latest: None,
        };
    };

    if info.sha256.is_none() {
        if let Some(url) = sha_url {
            if let Ok(r) = client.get(&url).send() {
                if r.status().is_success() {
                    if let Ok(txt) = r.text() {
                        info.sha256 = parse_sha256_text(&txt);
                    }
                }
            }
        }
    }

    classify_release(info)
}

fn classify_release(info: ReleaseInfo) -> UpdateCheckResult {
    if is_newer_version(CURRENT_VERSION, &info.version) {
        UpdateCheckResult::Available(info)
    } else {
        UpdateCheckResult::UpToDate {
            current: CURRENT_VERSION.to_owned(),
            latest: Some(info.version),
        }
    }
}

fn format_sha256_digest(digest: &[u8]) -> String {
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
fn sha256_bytes(data: &[u8]) -> String {
    format_sha256_digest(&Sha256::digest(data))
}

fn updates_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        PathBuf::from(local).join("Velum Code GPUI").join("updates")
    } else {
        std::env::temp_dir().join("velum-code-2-updates")
    }
}

/// Downloads the verified setup executable and launches `/quiet /relaunch`.
pub fn download_and_launch_installer(info: &ReleaseInfo) -> Result<PathBuf> {
    if !is_allowed_download_url(&info.installer_url) {
        bail!("Refused update download from untrusted host");
    }

    let dir = updates_dir();
    fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;

    let safe_version: String = info
        .version
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-' || *c == '_')
        .collect();
    let final_path = dir.join(format!("VelumCodeGPUI-Setup-{safe_version}.exe"));
    let part_path = dir.join(format!("VelumCodeGPUI-Setup-{safe_version}.exe.part"));

    let client = http_client(300)?;
    let mut resp = client
        .get(&info.installer_url)
        .send()
        .context("download update installer")?;
    if !resp.status().is_success() {
        bail!(
            "Installer download failed with HTTP {}",
            resp.status().as_u16()
        );
    }

    let mut out =
        File::create(&part_path).with_context(|| format!("create {}", part_path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total: u64 = 0;
    loop {
        let n = resp.read(&mut buf).context("read installer stream")?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        out.write_all(&buf[..n]).context("write installer chunk")?;
        total += n as u64;
    }
    out.flush()?;
    drop(out);

    if total < 1024 * 64 {
        let _ = fs::remove_file(&part_path);
        bail!("Downloaded installer is unexpectedly small ({total} bytes)");
    }

    let actual_sha = format_sha256_digest(&hasher.finalize());

    if let Some(expected) = &info.sha256 {
        if !actual_sha.eq_ignore_ascii_case(expected) {
            let _ = fs::remove_file(&part_path);
            return Err(anyhow!(
                "SHA-256 verification failed (expected {}, got {})",
                expected,
                actual_sha
            ));
        }
    }

    if final_path.exists() {
        let _ = fs::remove_file(&final_path);
    }
    fs::rename(&part_path, &final_path).context("finalize installer executable")?;

    let pid = std::process::id().to_string();
    let mut cmd = Command::new(&final_path);
    cmd.args(["/quiet", "/relaunch", "/waitpid", &pid]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW);
    }
    cmd.spawn()
        .with_context(|| format!("launch {}", final_path.display()))?;

    Ok(final_path)
}

/// Formats a byte size cleanly for the Settings updater readout.
pub fn format_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

/// Opens the GitHub Releases page in the default browser.
pub fn open_releases_page(url: &str) {
    let target = if url.starts_with("https://github.com/") {
        url
    } else {
        RELEASES_PAGE_URL
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = Command::new("cmd")
            .args(["/C", "start", "", target])
            .creation_flags(0x0800_0000)
            .spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("xdg-open").arg(target).spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_semver_versions_accurately() {
        assert!(is_newer_version("2.0.0", "2.0.1"));
        assert!(is_newer_version("2.0.0", "v2.1.0"));
        assert!(is_newer_version("2.0.0", "3.0.0"));
        assert!(is_newer_version("2.1.0-beta.1", "2.1.0"));
        assert!(!is_newer_version("2.0.0", "2.0.0"));
        assert!(!is_newer_version("2.0.0", "v2.0.0"));
        assert!(!is_newer_version("2.1.0", "2.0.9"));
        assert!(!is_newer_version("2.1.0", "2.1.0-rc.1"));
    }

    #[test]
    fn parses_ci_latest_manifest() {
        let raw = r#"{
            "version": "2.1.0",
            "tag": "v2.1.0",
            "published_at": "2026-12-07T20:30:00Z",
            "notes": "- Added auto-updater",
            "release_url": "https://github.com/velumix/velum-code-2/releases/tag/v2.1.0",
            "windows_x64": {
                "installer_url": "https://github.com/velumix/velum-code-2/releases/download/v2.1.0/VelumCodeGPUI-Setup.exe",
                "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                "size_bytes": 112000000
            }
        }"#;
        let info = parse_latest_manifest(raw).expect("manifest parses");
        assert_eq!(info.version, "2.1.0");
        assert_eq!(info.tag, "v2.1.0");
        assert_eq!(info.size_bytes, Some(112_000_000));
        assert!(info.sha256.is_some());
    }

    #[test]
    fn rejects_non_github_installer_urls() {
        assert!(is_allowed_download_url(
            "https://github.com/velumix/velum-code-2/releases/download/v2.1.0/VelumCodeGPUI-Setup.exe"
        ));
        assert!(!is_allowed_download_url("http://github.com/velumix/a.exe"));
        assert!(!is_allowed_download_url("https://evil.example/Setup.exe"));
    }

    #[test]
    fn parses_github_release_api_fallback() {
        let raw = r#"{
            "tag_name": "v2.2.0",
            "draft": false,
            "html_url": "https://github.com/velumix/velum-code-2/releases/tag/v2.2.0",
            "body": "Bug fixes and speedups.",
            "assets": [
                {
                    "name": "VelumCodeGPUI-Setup.exe",
                    "size": 108000000,
                    "browser_download_url": "https://github.com/velumix/velum-code-2/releases/download/v2.2.0/VelumCodeGPUI-Setup.exe"
                },
                {
                    "name": "VelumCodeGPUI-Setup.exe.sha256",
                    "browser_download_url": "https://github.com/velumix/velum-code-2/releases/download/v2.2.0/VelumCodeGPUI-Setup.exe.sha256"
                }
            ]
        }"#;
        let (info, sha_url) = parse_github_release_api(raw).expect("api parses");
        assert_eq!(info.version, "2.2.0");
        assert_eq!(info.size_bytes, Some(108_000_000));
        assert!(sha_url.is_some());
    }

    #[test]
    fn computes_sha256_hex() {
        // Canonical NIST FIPS 180-4 SHA-256 test vector for "abc".
        assert_eq!(
            sha256_bytes(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
