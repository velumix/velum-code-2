//! Unified GitHub Releases auto-updater shared by both the GPUI desktop shell
//! and the remote companion API.
//!
//! Checks `velumix/velum-code-2` (`latest.json` manifest first, falling back to
//! the GitHub Releases REST API + `.sha256`/`.sig` assets), enforces a mandatory
//! 64-hex SHA-256 digest, validates HTTPS GitHub hosts across every redirect hop,
//! and verifies the downloaded installer via Windows Authenticode OR a pinned
//! Ed25519 release signature before launching `/quiet /relaunch /waitpid <pid>`.
use crate::{AppHandle, State};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

pub const REPO_SLUG: &str = "velumix/velum-code-2";
pub const LATEST_MANIFEST_URL: &str =
    "https://github.com/velumix/velum-code-2/releases/latest/download/latest.json";
pub const LATEST_RELEASE_API_URL: &str =
    "https://api.github.com/repos/velumix/velum-code-2/releases/latest";
pub const RELEASES_PAGE_URL: &str = "https://github.com/velumix/velum-code-2/releases";
pub const EXPECTED_AUTHENTICODE_PUBLISHER: &str = "Velumix";
/// Pinned 32-byte Ed25519 release signing public key (lowercase 64-hex).
/// Can be overridden at build time via `VELUM_RELEASE_ED25519_PUBKEY`.
pub const RELEASE_ED25519_PUBLIC_KEY_HEX: &str =
    "502827313e96b0ce4fc34cc2e6481060b2d3491ae9ce7d78158c20b9bab1f37e";
const INSTALLER_ASSET_NAME: &str = "VelumCodeGPUI-Setup.exe";
const MIN_INSTALLER_BYTES: u64 = 64 * 1024;
const MAX_INSTALLER_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub version: String,
    pub tag: String,
    pub notes: String,
    pub release_url: String,
    pub installer_url: String,
    /// Mandatory lowercase 64-hex SHA-256 digest of the installer binary.
    pub sha256: String,
    /// Optional lowercase 128-hex Ed25519 signature over `ed25519_signing_message(version, sha256)`.
    pub ed25519_sig: Option<String>,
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

fn cmp_prerelease(a: &str, b: &str) -> std::cmp::Ordering {
    let mut a_parts = a.split('.');
    let mut b_parts = b.split('.');
    loop {
        match (a_parts.next(), b_parts.next()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(x), Some(y)) => {
                let x_num = x.parse::<u64>().ok();
                let y_num = y.parse::<u64>().ok();
                let ord = match (x_num, y_num) {
                    (Some(xn), Some(yn)) => xn.cmp(&yn),
                    (Some(_), None) => std::cmp::Ordering::Less, // numeric < non-numeric
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => x.cmp(y),
                };
                if ord != std::cmp::Ordering::Equal {
                    return ord;
                }
            }
        }
    }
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
            (Some(c), Some(n)) => cmp_prerelease(&n, &c) == std::cmp::Ordering::Greater,
        },
    }
}

/// Returns true iff `raw` is a valid 64-character hexadecimal SHA-256 digest.
pub fn is_valid_sha256(raw: &str) -> bool {
    raw.len() == 64 && raw.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Returns true iff `raw` is a valid 128-character hexadecimal Ed25519 signature (64 bytes).
pub fn is_valid_ed25519_sig(raw: &str) -> bool {
    raw.len() == 128 && raw.bytes().all(|b| b.is_ascii_hexdigit())
}

fn decode_hex(raw: &str) -> Option<Vec<u8>> {
    let (chunks, remainder) = raw.as_bytes().as_chunks::<2>();
    if !remainder.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(chunks.len());
    for &[hi_b, lo_b] in chunks {
        let hi = (hi_b as char).to_digit(16)?;
        let lo = (lo_b as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

/// Canonical domain-separated message signed by the Ed25519 release key.
/// Binds both the release version and the installer's SHA-256 digest.
pub fn ed25519_signing_message(version: &str, sha256: &str) -> String {
    let clean_version = version.trim().trim_start_matches(['v', 'V']);
    let clean_sha = sha256.trim().to_ascii_lowercase();
    format!("velum-code-2-installer-v1\nversion={clean_version}\nsha256={clean_sha}\n")
}

/// Returns the pinned 64-hex Ed25519 public key used to verify release signatures.
pub fn expected_ed25519_public_key_hex() -> &'static str {
    option_env!("VELUM_RELEASE_ED25519_PUBKEY")
        .map(str::trim)
        .filter(|s| is_valid_sha256(s))
        .unwrap_or(RELEASE_ED25519_PUBLIC_KEY_HEX)
}

/// Extracts a 128-hex lowercase Ed25519 signature from a `.sig` asset.
pub fn parse_ed25519_sig_text(text: &str) -> Option<String> {
    for line in text.lines() {
        let Some(token) = line.split_whitespace().next() else {
            continue;
        };
        if is_valid_ed25519_sig(token) {
            return Some(token.to_ascii_lowercase());
        }
    }
    None
}

/// Verifies a hex-encoded Ed25519 release signature over `(version, sha256)`
/// using the supplied 64-hex Ed25519 public key.
pub fn verify_ed25519_signature_with_pubkey(
    version: &str,
    sha256: &str,
    sig_hex: &str,
    pubkey_hex: &str,
) -> Result<(), String> {
    let clean_version = version.trim().trim_start_matches(['v', 'V']);
    if clean_version.is_empty() {
        return Err("Refusing Ed25519 verification for empty release version.".into());
    }
    let clean_sha = sha256.trim().to_ascii_lowercase();
    if !is_valid_sha256(&clean_sha) {
        return Err("Refusing Ed25519 verification without a valid 64-hex SHA-256 digest.".into());
    }
    let clean_sig = sig_hex.trim();
    if !is_valid_ed25519_sig(clean_sig) {
        return Err("Release Ed25519 signature is not a valid 128-hex digest.".into());
    }
    let clean_pub = pubkey_hex.trim();
    if !is_valid_sha256(clean_pub) {
        return Err("Pinned Ed25519 public key is invalid.".into());
    }
    let pub_bytes = decode_hex(clean_pub).ok_or("Pinned Ed25519 public key hex decode failed.")?;
    let sig_bytes = decode_hex(clean_sig).ok_or("Release Ed25519 signature hex decode failed.")?;
    let message = ed25519_signing_message(clean_version, &clean_sha);
    let public_key = ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, &pub_bytes);
    public_key
        .verify(message.as_bytes(), &sig_bytes)
        .map_err(|_| "Ed25519 release signature verification failed.".to_owned())
}

/// Verifies a hex-encoded Ed25519 release signature against the compiled-in
/// VelumCode release signing public key.
pub fn verify_ed25519_release_signature(
    version: &str,
    sha256: &str,
    sig_hex: &str,
) -> Result<(), String> {
    verify_ed25519_signature_with_pubkey(
        version,
        sha256,
        sig_hex,
        expected_ed25519_public_key_hex(),
    )
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

/// Validates that an initial installer/manifest download URL uses HTTPS
/// directly under `https://github.com/velumix/velum-code-2/releases/` without
/// userinfo or non-default ports.
pub fn is_allowed_download_url(raw: &str) -> bool {
    let Ok(parsed) = url::Url::parse(raw) else {
        return false;
    };
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
    {
        return false;
    }
    parsed.host_str() == Some("github.com")
        && parsed.path().starts_with("/velumix/velum-code-2/releases/")
}

/// Validates redirect hops during update checks/downloads. Allows the initial
/// GitHub Releases URLs, this repository's Releases API, and GitHub's signed
/// release-asset CDN hosts (`*.githubusercontent.com`).
pub fn is_allowed_redirect_url(raw: &str) -> bool {
    if is_allowed_download_url(raw) {
        return true;
    }
    let Ok(parsed) = url::Url::parse(raw) else {
        return false;
    };
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
    {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    match host {
        "api.github.com" => parsed
            .path()
            .starts_with("/repos/velumix/velum-code-2/releases"),
        "objects.githubusercontent.com"
        | "release-assets.githubusercontent.com"
        | "github-releases.githubusercontent.com" => true,
        _ => false,
    }
}

/// Parses our CI-generated `latest.json` release manifest.
/// A valid 64-hex `sha256` digest is mandatory.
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
        .filter(|s| is_valid_sha256(s))?;
    let ed25519_sig = win
        .get("ed25519_sig")
        .or_else(|| win.get("signature"))
        .and_then(serde_json::Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| is_valid_ed25519_sig(s));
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
        .filter(|u| u.starts_with("https://github.com/velumix/velum-code-2/"))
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
        ed25519_sig,
        size_bytes,
        published_at,
    })
}

/// Intermediate release metadata from the GitHub Releases REST API prior to
/// fetching the mandatory `.sha256` asset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingApiRelease {
    pub version: String,
    pub tag: String,
    pub notes: String,
    pub release_url: String,
    pub installer_name: String,
    pub installer_url: String,
    pub sha_asset_url: String,
    pub sig_asset_url: Option<String>,
    pub size_bytes: Option<u64>,
    pub published_at: Option<String>,
}

/// Parses a GitHub Releases REST API response (`/releases/latest`) as a
/// fallback when `latest.json` is absent. Requires both a trusted installer
/// asset and a trusted `.sha256` checksum asset.
pub fn parse_github_release_api(body: &str) -> Option<PendingApiRelease> {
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
    let installer_name = installer
        .get("name")
        .and_then(serde_json::Value::as_str)?
        .trim()
        .to_owned();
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
        .map(str::trim)
        .filter(|u| is_allowed_download_url(u))?
        .to_owned();

    let sig_asset_url = assets
        .iter()
        .find(|a| {
            a.get("name")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|n| {
                    let lower = n.to_ascii_lowercase();
                    lower.eq_ignore_ascii_case(&format!("{INSTALLER_ASSET_NAME}.sig"))
                        || lower.ends_with(".exe.sig")
                })
        })
        .and_then(|a| a.get("browser_download_url"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|u| is_allowed_download_url(u))
        .map(str::to_owned);

    let notes = json
        .get("body")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let release_url = json
        .get("html_url")
        .and_then(serde_json::Value::as_str)
        .filter(|u| u.starts_with("https://github.com/velumix/velum-code-2/"))
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{RELEASES_PAGE_URL}/tag/{tag}"));
    let published_at = json
        .get("published_at")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);

    Some(PendingApiRelease {
        version,
        tag,
        notes,
        release_url,
        installer_name,
        installer_url,
        sha_asset_url,
        sig_asset_url,
        size_bytes,
        published_at,
    })
}

/// Extracts a 64-hex SHA-256 digest from a `.sha256` or `SHA256SUMS.txt` file,
/// preferring a line that names `installer_name`.
pub fn parse_sha256_text(text: &str, installer_name: &str) -> Option<String> {
    let mut fallback = None;
    let mut valid_count = 0usize;
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(token) = parts.next() else {
            continue;
        };
        if !is_valid_sha256(token) {
            continue;
        }
        let digest = token.to_ascii_lowercase();
        valid_count += 1;
        if let Some(file_part) = parts.next() {
            let trimmed = file_part.trim_start_matches('*');
            if trimmed.eq_ignore_ascii_case(installer_name) {
                return Some(digest);
            }
        }
        if fallback.is_none() {
            fallback = Some(digest);
        }
    }
    if valid_count == 1 {
        fallback
    } else {
        None
    }
}

fn http_client(timeout: Duration, app_version: &str) -> Result<reqwest::blocking::Client, String> {
    let redirect = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.error("Too many redirects while fetching update.");
        }
        if !is_allowed_redirect_url(attempt.url().as_str()) {
            return attempt.error("Refused update redirect to untrusted host.");
        }
        attempt.follow()
    });
    reqwest::blocking::Client::builder()
        .user_agent(format!("velum-code-2/{app_version}"))
        .timeout(timeout)
        .redirect(redirect)
        .build()
        .map_err(|e| format!("Failed to build HTTP client: {e}"))
}

fn fetch_latest_release(
    timeout: Duration,
    app_version: &str,
) -> Result<Option<ReleaseInfo>, String> {
    let client = http_client(timeout, app_version)?;

    // Fast path: static `latest.json` asset (not subject to GitHub API rate limits).
    if let Ok(resp) = client
        .get(LATEST_MANIFEST_URL)
        .header("Cache-Control", "no-cache")
        .send()
    {
        if resp.status().is_success() {
            if let Ok(body) = resp.text() {
                if let Some(info) = parse_latest_manifest(&body) {
                    return Ok(Some(info));
                }
            }
        }
    }

    // Fallback: GitHub REST API `/releases/latest` + mandatory `.sha256` asset.
    let resp = client
        .get(LATEST_RELEASE_API_URL)
        .header("Accept", "application/vnd.github+json")
        .header("Cache-Control", "no-cache")
        .send()
        .map_err(|e| format!("Could not reach GitHub: {e}"))?;

    if resp.status().as_u16() == 404 {
        return Ok(None);
    }
    if !resp.status().is_success() {
        return Err(format!(
            "GitHub release check returned HTTP {}",
            resp.status().as_u16()
        ));
    }

    let body = resp
        .text()
        .map_err(|e| format!("Failed reading release info: {e}"))?;

    let Some(pending) = parse_github_release_api(&body) else {
        return Err(
            "Latest GitHub release is missing a verified Windows installer or SHA-256 checksum."
                .into(),
        );
    };

    let sha_resp = client
        .get(&pending.sha_asset_url)
        .header("Cache-Control", "no-cache")
        .send()
        .map_err(|e| format!("Could not download release SHA-256 checksum: {e}"))?;
    if !sha_resp.status().is_success() {
        return Err(format!(
            "SHA-256 checksum download returned HTTP {}",
            sha_resp.status().as_u16()
        ));
    }
    let sha_text = sha_resp
        .text()
        .map_err(|e| format!("Failed reading SHA-256 checksum: {e}"))?;
    let sha256 = parse_sha256_text(&sha_text, &pending.installer_name).ok_or_else(|| {
        "Release SHA-256 checksum asset did not contain a valid 64-hex digest.".to_owned()
    })?;

    let ed25519_sig = if let Some(sig_url) = &pending.sig_asset_url {
        client
            .get(sig_url)
            .header("Cache-Control", "no-cache")
            .send()
            .ok()
            .filter(|r| r.status().is_success())
            .and_then(|r| r.text().ok())
            .and_then(|t| parse_ed25519_sig_text(&t))
    } else {
        None
    };

    Ok(Some(ReleaseInfo {
        version: pending.version,
        tag: pending.tag,
        notes: pending.notes,
        release_url: pending.release_url,
        installer_url: pending.installer_url,
        sha256,
        ed25519_sig,
        size_bytes: pending.size_bytes,
        published_at: pending.published_at,
    }))
}

/// Checks GitHub Releases for a newer verified version of VelumCode 2.0 (blocking).
pub fn check_for_updates(current_version: &str) -> UpdateCheckResult {
    match fetch_latest_release(Duration::from_secs(15), current_version) {
        Ok(Some(info)) => {
            if is_newer_version(current_version, &info.version) {
                UpdateCheckResult::Available(info)
            } else {
                UpdateCheckResult::UpToDate {
                    current: current_version.to_owned(),
                    latest: Some(info.version),
                }
            }
        }
        Ok(None) => UpdateCheckResult::UpToDate {
            current: current_version.to_owned(),
            latest: None,
        },
        Err(err) => UpdateCheckResult::Failed(err),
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

/// Computes and verifies a file's SHA-256 digest against a mandatory 64-hex value.
pub fn verify_file_sha256(path: &Path, expected_hex: &str) -> Result<(), String> {
    if !is_valid_sha256(expected_hex) {
        return Err("Refusing update without a valid 64-character SHA-256 digest.".into());
    }
    let mut file =
        File::open(path).map_err(|e| format!("Failed to open installer for verification: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total: u64 = 0;
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("Failed reading installer for verification: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
        if total > MAX_INSTALLER_BYTES {
            return Err("Installer exceeds maximum permitted size.".into());
        }
    }
    let actual = format_sha256_digest(&hasher.finalize());
    let expected = expected_hex.to_ascii_lowercase();
    if !constant_time_eq(actual.as_bytes(), expected.as_bytes()) {
        return Err(format!(
            "SHA-256 verification failed (expected {expected}, got {actual})."
        ));
    }
    Ok(())
}

/// Verified Windows Authenticode signer identity extracted from a `WinVerifyTrust`
/// certificate chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthenticodeIdentity {
    /// Simple display name (CN / Organization) for diagnostics.
    pub display_name: String,
    /// Full X.500 Subject Distinguished Name (e.g. `CN=..., O=..., L=..., S=..., C=...`).
    pub subject_x500: String,
    /// Full X.500 Issuer Distinguished Name.
    pub issuer_x500: String,
    /// Lowercase 64-hex SHA-256 digest of the DER-encoded leaf signer certificate.
    pub cert_sha256: String,
}

/// Pinning policy enforced against a verified Windows Authenticode signer identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthenticodePin {
    /// Exact lowercase 64-hex leaf certificate SHA-256 thumbprint pin.
    CertSha256(String),
    /// Pin to the currently running signed executable's identity: accepts either
    /// the exact same certificate SHA-256 or a renewed certificate with the exact
    /// same full X.500 Subject DN and Issuer DN.
    RunningExecutable(AuthenticodeIdentity),
    /// Exact full X.500 Subject Distinguished Name pin (e.g. baked in at release build time).
    SubjectX500(String),
    /// Fallback strict publisher pin requiring both display name and X.500 `O=`
    /// organization attribute to match (never accepting bare CN-only spoofs).
    PublisherOrg(String),
}

fn parse_x500_rdns(dn: &str) -> Option<Vec<(String, String)>> {
    let mut rdns = Vec::new();
    let mut rest = dn.trim();
    if rest.is_empty() {
        return None;
    }
    while !rest.is_empty() {
        let (k, after_eq) = rest.split_once('=')?;
        let mut key = k.trim().to_ascii_uppercase();
        if key == "ST" {
            key = "S".to_owned();
        }
        if key.is_empty() {
            return None;
        }
        let after_eq = after_eq.trim_start();
        let (val, next) = if let Some(quoted) = after_eq.strip_prefix('"') {
            let end = quoted.find('"')?;
            let v = &quoted[..end];
            let rem = quoted[end + 1..].trim_start();
            (v, rem.strip_prefix(',').unwrap_or(rem).trim_start())
        } else if let Some((v, rem)) = after_eq.split_once(',') {
            (v.trim(), rem.trim_start())
        } else {
            (after_eq.trim(), "")
        };
        if val.is_empty() {
            return None;
        }
        rdns.push((key, val.to_ascii_lowercase()));
        rest = next;
    }
    rdns.sort();
    Some(rdns)
}

fn x500_dn_eq(a: &str, b: &str) -> bool {
    match (parse_x500_rdns(a), parse_x500_rdns(b)) {
        (Some(lhs), Some(rhs)) => !lhs.is_empty() && lhs == rhs,
        _ => false,
    }
}

fn extract_x500_attr(subject_x500: &str, key: &str) -> Option<String> {
    let mut target = key.trim().to_ascii_uppercase();
    if target == "ST" {
        target = "S".to_owned();
    }
    parse_x500_rdns(subject_x500)?
        .into_iter()
        .find(|(k, _)| k == &target)
        .map(|(_, v)| v)
}

/// Evaluates a verified `AuthenticodeIdentity` against an `AuthenticodePin`.
pub fn check_authenticode_identity(
    identity: &AuthenticodeIdentity,
    pin: &AuthenticodePin,
) -> Result<(), String> {
    match pin {
        AuthenticodePin::CertSha256(expected_sha) => {
            let expected = expected_sha.trim().to_ascii_lowercase();
            if !is_valid_sha256(&expected) {
                return Err("Invalid expected Authenticode certificate SHA-256 pin.".into());
            }
            if !constant_time_eq(identity.cert_sha256.as_bytes(), expected.as_bytes()) {
                return Err(format!(
                    "Update installer Authenticode certificate SHA-256 ({}) does not match pinned certificate ({expected}).",
                    identity.cert_sha256
                ));
            }
            Ok(())
        }
        AuthenticodePin::RunningExecutable(running) => {
            if constant_time_eq(
                identity.cert_sha256.as_bytes(),
                running.cert_sha256.as_bytes(),
            ) {
                return Ok(());
            }
            if x500_dn_eq(&identity.subject_x500, &running.subject_x500)
                && x500_dn_eq(&identity.issuer_x500, &running.issuer_x500)
            {
                return Ok(());
            }
            Err(format!(
                "Update installer Authenticode identity (subject=\"{}\", issuer=\"{}\") does not match the running binary's verified certificate (subject=\"{}\", issuer=\"{}\").",
                identity.subject_x500,
                identity.issuer_x500,
                running.subject_x500,
                running.issuer_x500
            ))
        }
        AuthenticodePin::SubjectX500(expected_subject) => {
            let expected = expected_subject.trim();
            if expected.is_empty() || !x500_dn_eq(&identity.subject_x500, expected) {
                return Err(format!(
                    "Update installer Authenticode subject \"{}\" does not match pinned subject \"{expected}\".",
                    identity.subject_x500
                ));
            }
            Ok(())
        }
        AuthenticodePin::PublisherOrg(expected_org) => {
            let expected = expected_org.trim();
            let org = extract_x500_attr(&identity.subject_x500, "O");
            if !identity.display_name.eq_ignore_ascii_case(expected)
                || !org.is_some_and(|o| o.eq_ignore_ascii_case(expected))
            {
                return Err(format!(
                    "Update installer Authenticode publisher (display=\"{}\", subject=\"{}\") does not match expected organization \"{expected}\".",
                    identity.display_name, identity.subject_x500
                ));
            }
            Ok(())
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
enum AuthenticodeInspection {
    Signed(AuthenticodeIdentity),
    /// `TRUST_E_NOSIGNATURE`: file genuinely has no Authenticode signature.
    Unsigned,
    /// `WinVerifyTrust` returned a non-zero error other than `TRUST_E_NOSIGNATURE`
    /// (for example offline/transient revocation failure or untrusted chain).
    VerificationFailed(String),
}

/// Inspects a Windows PE file's Authenticode status via `WinVerifyTrust` with
/// whole-chain revocation checking, distinguishing genuinely unsigned binaries
/// (`TRUST_E_NOSIGNATURE`) from verification/revocation failures.
#[cfg(windows)]
fn inspect_authenticode_status(path: &Path) -> AuthenticodeInspection {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{HANDLE, HWND, INVALID_HANDLE_VALUE};
    use windows::Win32::Security::Cryptography::{
        CertGetNameStringW, CERT_CONTEXT, CERT_NAME_ISSUER_FLAG, CERT_NAME_RDN_TYPE,
        CERT_NAME_SIMPLE_DISPLAY_TYPE, CERT_X500_NAME_STR,
    };
    use windows::Win32::Security::WinTrust::{
        WTHelperGetProvCertFromChain, WTHelperGetProvSignerFromChain,
        WTHelperProvDataFromStateData, WinVerifyTrust, WINTRUST_ACTION_GENERIC_VERIFY_V2,
        WINTRUST_DATA, WINTRUST_DATA_0, WINTRUST_FILE_INFO, WTD_CHOICE_FILE,
        WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT, WTD_REVOKE_WHOLECHAIN, WTD_STATEACTION_CLOSE,
        WTD_STATEACTION_VERIFY, WTD_UI_NONE,
    };

    const TRUST_E_NOSIGNATURE: i32 = 0x800B_0100_u32 as i32;

    let wide_path: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut file_info = WINTRUST_FILE_INFO {
        cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(wide_path.as_ptr()),
        hFile: HANDLE::default(),
        pgKnownSubject: std::ptr::null_mut(),
    };
    let mut trust_data = WINTRUST_DATA {
        cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_WHOLECHAIN,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 {
            pFile: &mut file_info,
        },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT,
        ..Default::default()
    };
    let mut action_id = WINTRUST_ACTION_GENERIC_VERIFY_V2;

    let status = unsafe {
        WinVerifyTrust(
            HWND(INVALID_HANDLE_VALUE.0),
            &mut action_id,
            &mut trust_data as *mut WINTRUST_DATA as *mut c_void,
        )
    };

    let inspection = if status == 0 {
        match extract_signer_identity(trust_data.hWVTStateData) {
            Ok(identity) => AuthenticodeInspection::Signed(identity),
            Err(err) => AuthenticodeInspection::VerificationFailed(err),
        }
    } else if status == TRUST_E_NOSIGNATURE {
        AuthenticodeInspection::Unsigned
    } else {
        AuthenticodeInspection::VerificationFailed(format!(
            "Update installer failed Windows Authenticode verification (status 0x{:08X}).",
            status as u32
        ))
    };

    // Always close the WinVerifyTrust state handle.
    trust_data.dwStateAction = WTD_STATEACTION_CLOSE;
    unsafe {
        let _ = WinVerifyTrust(
            HWND(INVALID_HANDLE_VALUE.0),
            &mut action_id,
            &mut trust_data as *mut WINTRUST_DATA as *mut c_void,
        );
    }

    return inspection;

    unsafe fn read_cert_name(
        p_cert: *const CERT_CONTEXT,
        name_type: u32,
        flags: u32,
        type_para: Option<*const c_void>,
    ) -> Result<String, String> {
        let len = CertGetNameStringW(p_cert, name_type, flags, type_para, None);
        if len <= 1 {
            return Err("Authenticode signer certificate is missing required name fields.".into());
        }
        let mut buf = vec![0u16; len as usize];
        let written = CertGetNameStringW(p_cert, name_type, flags, type_para, Some(&mut buf));
        if written <= 1 {
            return Err("Could not read Authenticode signer certificate name.".into());
        }
        let name = String::from_utf16_lossy(&buf[..(written as usize - 1)])
            .trim()
            .to_owned();
        if name.is_empty() {
            Err("Authenticode signer certificate name is empty.".into())
        } else {
            Ok(name)
        }
    }

    fn extract_signer_identity(state_data: HANDLE) -> Result<AuthenticodeIdentity, String> {
        if state_data.is_invalid() || state_data.0.is_null() {
            return Err("Authenticode verification returned no signer state.".into());
        }
        unsafe {
            let prov_data = WTHelperProvDataFromStateData(state_data);
            if prov_data.is_null() {
                return Err("Authenticode provider data is unavailable.".into());
            }
            let signer = WTHelperGetProvSignerFromChain(prov_data, 0, false, 0);
            if signer.is_null() {
                return Err("Authenticode signer chain is empty.".into());
            }
            let cert = WTHelperGetProvCertFromChain(signer, 0);
            if cert.is_null() || (*cert).pCert.is_null() {
                return Err("Authenticode signer certificate is missing.".into());
            }
            let p_cert = (*cert).pCert;
            if (*p_cert).pbCertEncoded.is_null() || (*p_cert).cbCertEncoded == 0 {
                return Err("Authenticode signer certificate bytes are missing.".into());
            }
            let der = std::slice::from_raw_parts(
                (*p_cert).pbCertEncoded,
                (*p_cert).cbCertEncoded as usize,
            );
            let cert_sha256 = format_sha256_digest(&Sha256::digest(der));
            let display_name = read_cert_name(p_cert, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, None)?;
            let x500_flag: u32 = CERT_X500_NAME_STR.0;
            let subject_x500 = read_cert_name(
                p_cert,
                CERT_NAME_RDN_TYPE,
                0,
                Some(&x500_flag as *const u32 as *const c_void),
            )?;
            let issuer_x500 = read_cert_name(
                p_cert,
                CERT_NAME_RDN_TYPE,
                CERT_NAME_ISSUER_FLAG,
                Some(&x500_flag as *const u32 as *const c_void),
            )?;
            Ok(AuthenticodeIdentity {
                display_name,
                subject_x500,
                issuer_x500,
                cert_sha256,
            })
        }
    }
}

/// Verifies a Windows PE file's Authenticode signature via `WinVerifyTrust`
/// with whole-chain revocation checking (`WTD_REVOKE_WHOLECHAIN` +
/// `WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT`) and returns the verified signer's
/// full certificate identity.
#[cfg(windows)]
pub fn inspect_authenticode_identity(path: &Path) -> Result<AuthenticodeIdentity, String> {
    match inspect_authenticode_status(path) {
        AuthenticodeInspection::Signed(identity) => Ok(identity),
        AuthenticodeInspection::Unsigned => Err(
            "Update installer is not Authenticode-signed. Refusing to execute; download and verify manually from GitHub Releases."
                .into(),
        ),
        AuthenticodeInspection::VerificationFailed(err) => Err(err),
    }
}

#[cfg(not(windows))]
pub fn inspect_authenticode_identity(_path: &Path) -> Result<AuthenticodeIdentity, String> {
    Err("Windows Authenticode verification is only supported on Windows.".into())
}

/// Verifies a Windows PE file's Authenticode signature via `WinVerifyTrust` and
/// returns the verified signer's simple display name (publisher).
pub fn inspect_authenticode_publisher(path: &Path) -> Result<String, String> {
    inspect_authenticode_identity(path).map(|id| id.display_name)
}

/// Verifies that `path` has a valid Windows Authenticode signature matching `pin`.
pub fn verify_authenticode_with_pin(
    path: &Path,
    pin: &AuthenticodePin,
) -> Result<AuthenticodeIdentity, String> {
    let identity = inspect_authenticode_identity(path)?;
    check_authenticode_identity(&identity, pin)?;
    Ok(identity)
}

/// Verifies that `path` has a valid Windows Authenticode signature whose display
/// name AND X.500 Organization (`O=`) match `expected_publisher` (case-insensitive).
pub fn verify_authenticode_with_publisher(
    path: &Path,
    expected_publisher: &str,
) -> Result<String, String> {
    let pin = AuthenticodePin::PublisherOrg(expected_publisher.trim().to_owned());
    verify_authenticode_with_pin(path, &pin).map(|id| id.display_name)
}

fn expected_authenticode_pin_with_running(
    running_identity: Option<&AuthenticodeIdentity>,
) -> AuthenticodePin {
    if let Some(sha) = option_env!("VELUM_AUTHENTICODE_CERT_SHA256")
        .map(str::trim)
        .filter(|s| is_valid_sha256(s))
    {
        return AuthenticodePin::CertSha256(sha.to_ascii_lowercase());
    }
    if let Some(identity) = running_identity {
        return AuthenticodePin::RunningExecutable(identity.clone());
    }
    if let Some(subject) = option_env!("VELUM_AUTHENTICODE_SUBJECT")
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return AuthenticodePin::SubjectX500(subject.to_owned());
    }
    AuthenticodePin::PublisherOrg(EXPECTED_AUTHENTICODE_PUBLISHER.to_owned())
}

/// Resolves the expected Authenticode pin in priority order:
/// 1. Compile-time leaf certificate SHA-256 (`VELUM_AUTHENTICODE_CERT_SHA256`), if set.
/// 2. Currently running executable's verified Authenticode identity (pins exact cert
///    SHA-256 or identical full X.500 Subject + Issuer DN on renewal).
/// 3. Compile-time full X.500 Subject DN (`VELUM_AUTHENTICODE_SUBJECT`), if set.
/// 4. Fallback strict Organization + display name pin (`EXPECTED_AUTHENTICODE_PUBLISHER`).
pub fn expected_authenticode_pin() -> AuthenticodePin {
    #[cfg(windows)]
    let running =
        std::env::current_exe()
            .ok()
            .and_then(|exe| match inspect_authenticode_status(&exe) {
                AuthenticodeInspection::Signed(identity) => Some(identity),
                AuthenticodeInspection::Unsigned
                | AuthenticodeInspection::VerificationFailed(_) => None,
            });
    #[cfg(not(windows))]
    let running: Option<AuthenticodeIdentity> = None;
    expected_authenticode_pin_with_running(running.as_ref())
}

/// Verifies a downloaded installer against the expected Authenticode pin.
pub fn verify_authenticode_publisher(path: &Path) -> Result<String, String> {
    let pin = expected_authenticode_pin();
    verify_authenticode_with_pin(path, &pin).map(|id| id.display_name)
}

fn verify_installer_signature_with_running(
    installer_path: &Path,
    version: &str,
    expected_sha256: &str,
    ed25519_sig: Option<&str>,
    running_status: AuthenticodeInspection,
) -> Result<String, String> {
    match running_status {
        AuthenticodeInspection::Signed(running_identity) => {
            // Reuse the already-verified running executable identity so
            // WinVerifyTrust is not invoked on current_exe() a second time.
            let pin = expected_authenticode_pin_with_running(Some(&running_identity));
            let identity = verify_authenticode_with_pin(installer_path, &pin)?;
            Ok(format!("Authenticode ({})", identity.display_name))
        }
        AuthenticodeInspection::VerificationFailed(err) => {
            // Fail closed: the running executable is not genuinely unsigned
            // (`TRUST_E_NOSIGNATURE`), e.g. offline/transient revocation check
            // failed. Never silently downgrade to unsigned/Ed25519 verification.
            Err(format!(
                "Refusing to downgrade update verification because Authenticode verification of the running executable failed: {err}"
            ))
        }
        AuthenticodeInspection::Unsigned => {
            let pin = expected_authenticode_pin_with_running(None);
            match verify_authenticode_with_pin(installer_path, &pin) {
                Ok(identity) => Ok(format!("Authenticode ({})", identity.display_name)),
                Err(auth_err) => {
                    if let Some(sig) = ed25519_sig {
                        verify_ed25519_release_signature(version, expected_sha256, sig).map_err(
                            |ed_err| {
                                format!(
                                    "Update installer cryptographic verification failed: {ed_err} ({auth_err})"
                                )
                            },
                        )?;
                        Ok("Ed25519".to_owned())
                    } else {
                        Err(auth_err)
                    }
                }
            }
        }
    }
}

/// Verifies cryptographic release trust for a downloaded installer whose SHA-256
/// digest has already been verified against `expected_sha256`:
/// - If the currently running binary is itself validly Authenticode-signed,
///   enforces Authenticode pinning (never downgrades to an Authenticode-unsigned build).
/// - If `WinVerifyTrust` fails on the running binary with anything other than
///   `TRUST_E_NOSIGNATURE` (such as offline revocation failures), fails closed
///   instead of downgrading.
/// - Only when the running binary is genuinely unsigned (`TRUST_E_NOSIGNATURE`)
///   accepts either a valid pinned Windows Authenticode signature OR a valid
///   Ed25519 release signature over `(version, expected_sha256)` under the
///   compiled-in public key.
/// - Fails closed if neither cryptographic signature is valid.
pub fn verify_installer_signature(
    installer_path: &Path,
    version: &str,
    expected_sha256: &str,
    ed25519_sig: Option<&str>,
) -> Result<String, String> {
    #[cfg(windows)]
    let running_status = match std::env::current_exe() {
        Ok(exe) => inspect_authenticode_status(&exe),
        Err(err) => AuthenticodeInspection::VerificationFailed(format!(
            "Could not resolve running executable path: {err}"
        )),
    };
    #[cfg(not(windows))]
    let running_status = AuthenticodeInspection::Unsigned;

    verify_installer_signature_with_running(
        installer_path,
        version,
        expected_sha256,
        ed25519_sig,
        running_status,
    )
}

fn sanitize_version_slug(version: &str) -> String {
    let clean: String = version
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-' || *c == '_')
        .collect();
    if clean.is_empty() {
        "update".to_owned()
    } else {
        clean
    }
}

/// Downloads an installer into `dest_dir`, verifies its mandatory 64-hex
/// SHA-256 digest and Windows Authenticode publisher signature, and atomically
/// moves it into place. Removes partial/unverified files on any failure.
pub fn download_and_verify_installer(
    info: &ReleaseInfo,
    dest_dir: &Path,
    app_version: &str,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<PathBuf, String> {
    if !is_allowed_download_url(&info.installer_url) {
        return Err("Refused update download from untrusted host.".into());
    }
    if !is_valid_sha256(&info.sha256) {
        return Err("Refusing update without a valid 64-character SHA-256 digest.".into());
    }

    fs::create_dir_all(dest_dir)
        .map_err(|e| format!("Failed to create {}: {e}", dest_dir.display()))?;

    let safe_version = sanitize_version_slug(&info.version);
    let final_path = dest_dir.join(format!("VelumCodeGPUI-Setup-{safe_version}.exe"));
    let unique_suffix = uuid::Uuid::new_v4().simple();
    let part_path = dest_dir.join(format!(
        "VelumCodeGPUI-Setup-{safe_version}-{unique_suffix}.exe.part"
    ));

    let client = http_client(Duration::from_secs(300), app_version)?;
    let mut resp = client
        .get(&info.installer_url)
        .header("Cache-Control", "no-cache")
        .send()
        .map_err(|e| format!("Installer download failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "Installer download failed with HTTP {}",
            resp.status().as_u16()
        ));
    }
    if !is_allowed_redirect_url(resp.url().as_str()) {
        return Err("Refused update download after redirect to untrusted host.".into());
    }

    let total_hint = info.size_bytes.or(resp.content_length());
    let mut out = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&part_path)
        .map_err(|e| format!("Failed to create {}: {e}", part_path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total: u64 = 0;
    let mut last_progress = std::time::Instant::now();
    loop {
        let n = match resp.read(&mut buf) {
            Ok(n) => n,
            Err(e) => {
                drop(out);
                let _ = fs::remove_file(&part_path);
                return Err(format!("Failed reading installer stream: {e}"));
            }
        };
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > MAX_INSTALLER_BYTES {
            drop(out);
            let _ = fs::remove_file(&part_path);
            return Err("Downloaded installer exceeds the 512 MiB safety limit.".into());
        }
        hasher.update(&buf[..n]);
        if let Err(e) = out.write_all(&buf[..n]) {
            drop(out);
            let _ = fs::remove_file(&part_path);
            return Err(format!("Failed writing installer chunk: {e}"));
        }
        if last_progress.elapsed() >= Duration::from_millis(250) {
            on_progress(total, total_hint);
            last_progress = std::time::Instant::now();
        }
    }
    if let Err(e) = out.flush() {
        drop(out);
        let _ = fs::remove_file(&part_path);
        return Err(format!("Failed flushing installer file: {e}"));
    }
    drop(out);

    if total < MIN_INSTALLER_BYTES {
        let _ = fs::remove_file(&part_path);
        return Err(format!(
            "Downloaded installer is unexpectedly small ({total} bytes)."
        ));
    }

    // All bytes have arrived. Report verification separately from the
    // successful return, which alone indicates a launchable installer.
    on_progress(total, Some(total));
    let actual_sha = format_sha256_digest(&hasher.finalize());
    let expected_sha = info.sha256.to_ascii_lowercase();
    if !constant_time_eq(actual_sha.as_bytes(), expected_sha.as_bytes()) {
        let _ = fs::remove_file(&part_path);
        return Err(format!(
            "SHA-256 verification failed (expected {expected_sha}, got {actual_sha})."
        ));
    }

    if let Err(err) = verify_installer_signature(
        &part_path,
        &info.version,
        &info.sha256,
        info.ed25519_sig.as_deref(),
    ) {
        let _ = fs::remove_file(&part_path);
        return Err(err);
    }

    if final_path.exists() {
        let _ = fs::remove_file(&final_path);
    }
    if let Err(e) = fs::rename(&part_path, &final_path) {
        let _ = fs::remove_file(&part_path);
        return Err(format!("Failed finalizing installer executable: {e}"));
    }
    Ok(final_path)
}

/// Re-verifies SHA-256 and cryptographic signature (Authenticode or Ed25519)
/// immediately before launching the installer in quiet relaunch mode.
pub fn launch_verified_installer(installer_path: &Path, info: &ReleaseInfo) -> Result<(), String> {
    verify_file_sha256(installer_path, &info.sha256)?;
    verify_installer_signature(
        installer_path,
        &info.version,
        &info.sha256,
        info.ed25519_sig.as_deref(),
    )?;

    let pid = std::process::id().to_string();
    let mut cmd = std::process::Command::new(installer_path);
    cmd.args(["/quiet", "/relaunch", "/waitpid", &pid]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW);
    }
    cmd.spawn()
        .map_err(|e| format!("Could not start the update installer: {e}"))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Backend UpdateState & Remote Companion API bookkeeping
// ---------------------------------------------------------------------------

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
    info: ReleaseInfo,
    installer_path: Option<PathBuf>,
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
    let directory = crate::paths::config_dir_override()
        .map(Ok)
        .unwrap_or_else(|| app.path().app_config_dir())?;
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
        .is_some_and(|update| update.installer_path.is_some())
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
    let current = current_version();
    let version_for_fetch = current.clone();
    let feed = crate::async_runtime::spawn_blocking(move || {
        fetch_latest_release(deadline, &version_for_fetch)
    })
    .await
    .map_err(|e| e.to_string())?;
    let result = async {
        let Some(info) = feed? else {
            *pending = None;
            publish(app, |s| {
                s.checked_at = Some(chrono::Utc::now().to_rfc3339());
                s.phase = Phase::Current;
                s.version = None;
                s.downloaded = 0;
                s.total = None;
            });
            return Ok(state
                .status
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone());
        };
        publish(app, |s| {
            s.checked_at = Some(chrono::Utc::now().to_rfc3339());
        });
        if !is_newer_version(&current, &info.version) {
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
            s.version = Some(info.version.clone());
            s.downloaded = 0;
            s.total = info.size_bytes;
        });
        *pending = Some(Pending {
            info,
            installer_path: None,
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
    if pending.installer_path.is_some() {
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
        s.total = pending.info.size_bytes;
    });
    let dir = crate::paths::config_dir_override()
        .map(Ok)
        .unwrap_or_else(|| app.path().app_config_dir())
        .map_err(|e| e.to_string())?
        .join("updates");
    let info = pending.info.clone();
    let app_ver = current_version();
    let progress_app = app.clone();
    let fetched = crate::async_runtime::spawn_blocking(move || {
        download_and_verify_installer(&info, &dir, &app_ver, |downloaded, total| {
            publish(&progress_app, |s| {
                s.downloaded = downloaded;
                s.total = total;
            });
        })
    })
    .await
    .map_err(|e| e.to_string())?;
    match fetched {
        Ok(path) => {
            let length = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            pending.installer_path = Some(path);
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
    // Keep the pending lock held through verification and installer launch so
    // concurrent checks/downloads/installs cannot race or overwrite the file.
    let pending_guard = state
        .pending
        .try_lock()
        .map_err(|_| "An update operation is already in progress.")?;
    let (info, installer_path) = {
        let pending = pending_guard.as_ref().ok_or("Download an update first.")?;
        let installer_path = pending
            .installer_path
            .clone()
            .ok_or("The update has not finished downloading.")?;
        (pending.info.clone(), installer_path)
    };
    let version = info.version.clone();
    let agents = app.state::<crate::runner::AgentState>();
    agents.begin_update()?;

    let app_for_prep = app.clone();
    let version_for_prep = version.clone();
    let prep = crate::async_runtime::spawn_blocking(move || -> Result<(), String> {
        let state = app_for_prep.state::<UpdateState>();
        crate::history::flush_before_update(&app_for_prep)
            .map_err(|error| format!("Could not save conversations before restarting: {error}"))?;
        let current = current_version();
        save_preferences(&state, |p| {
            p.install_error = None;
            p.attempted_from = Some(current);
            p.attempted_version = Some(version_for_prep.clone());
        })
        .map_err(|error| format!("Could not save update settings before restarting: {error}"))?;
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|res| res);
    if let Err(error) = prep {
        agents.cancel_update();
        return Err(error);
    }
    publish(app, |s| {
        s.phase = Phase::Installing;
        s.error = None;
    });
    // Run SHA-256 + cryptographic signature verification and spawn once on a blocking thread.
    let launch_result = crate::async_runtime::spawn_blocking(move || {
        launch_verified_installer(&installer_path, &info)
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|res| res);
    if let Err(message) = launch_result {
        agents.cancel_update();
        let _ = save_preferences(&state, |p| {
            p.attempted_from = None;
            p.attempted_version = None;
        });
        publish(app, |s| {
            s.phase = Phase::Ready;
            s.error = Some(message.clone());
        });
        return Err(message);
    }
    drop(pending_guard);
    // Defer teardown + exit briefly so remote HTTP callers receive the 200 OK
    // confirmation before the process exits.
    let app_for_exit = app.clone();
    crate::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(250)).await;
        crate::shutdown(&app_for_exit);
        std::process::exit(0);
    });
    Ok(())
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

    const VALID_SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn is_newer_version_handles_semver_prerelease_precedence() {
        assert!(is_newer_version("2.0.0", "2.0.1"));
        assert!(is_newer_version("2.0.0-beta.1", "2.0.0"));
        assert!(!is_newer_version("2.0.0", "2.0.0-beta.1"));
        assert!(is_newer_version("1.0.0-alpha.2", "1.0.0-alpha.10"));
        assert!(is_newer_version("1.0.0-alpha.1", "1.0.0-alpha.beta"));
        assert!(is_newer_version("1.0.0-alpha.beta", "1.0.0-beta"));
        assert!(is_newer_version("1.0.0-beta", "1.0.0-beta.2"));
        assert!(is_newer_version("1.0.0-beta.2", "1.0.0-beta.11"));
        assert!(is_newer_version("1.0.0-rc.1", "1.0.0"));
        assert!(!is_newer_version("1.0.0-alpha.10", "1.0.0-alpha.2"));
    }

    #[test]
    fn latest_manifest_requires_trusted_url_and_valid_64_hex_sha256() {
        let valid = format!(
            r#"{{
                "version": "2.23.0",
                "tag": "v2.23.0",
                "notes": "- Unified updater",
                "release_url": "https://github.com/velumix/velum-code-2/releases/tag/v2.23.0",
                "windows_x64": {{
                    "installer_url": "https://github.com/velumix/velum-code-2/releases/download/v2.23.0/VelumCodeGPUI-Setup.exe",
                    "sha256": "{VALID_SHA}",
                    "size_bytes": 42
                }}
            }}"#
        );
        let info = parse_latest_manifest(&valid).expect("valid manifest parses");
        assert_eq!(info.version, "2.23.0");
        assert_eq!(info.sha256, VALID_SHA);
        assert_eq!(info.size_bytes, Some(42));

        // Missing or short SHA-256 must be rejected.
        let short_sha = r#"{"version":"2.23.0","windows_x64":{"installer_url":"https://github.com/velumix/velum-code-2/releases/download/v2.23.0/VelumCodeGPUI-Setup.exe","sha256":"abc","size_bytes":42}}"#;
        assert!(parse_latest_manifest(short_sha).is_none());

        let missing_sha = r#"{"version":"2.23.0","windows_x64":{"installer_url":"https://github.com/velumix/velum-code-2/releases/download/v2.23.0/VelumCodeGPUI-Setup.exe"}}"#;
        assert!(parse_latest_manifest(missing_sha).is_none());

        // Untrusted host or foreign GitHub repo must be rejected.
        let hostile = format!(
            r#"{{"version":"9.9.9","windows_x64":{{"installer_url":"https://example.com/evil.exe","sha256":"{VALID_SHA}"}}}}"#
        );
        assert!(parse_latest_manifest(&hostile).is_none());
        let foreign_repo = format!(
            r#"{{"version":"9.9.9","windows_x64":{{"installer_url":"https://github.com/attacker/evil/releases/download/v9.9.9/VelumCodeGPUI-Setup.exe","sha256":"{VALID_SHA}"}}}}"#
        );
        assert!(parse_latest_manifest(&foreign_repo).is_none());
    }

    #[test]
    fn verifies_file_sha256_and_rejects_invalid_or_mismatched_digests() {
        let path = std::env::temp_dir().join(format!(
            "velum-updater-sha-test-{}.bin",
            uuid::Uuid::new_v4()
        ));
        fs::write(&path, b"abc").unwrap();
        // Canonical NIST FIPS 180-4 SHA-256 test vector for "abc".
        let expected = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(verify_file_sha256(&path, expected).is_ok());
        assert!(verify_file_sha256(&path, VALID_SHA).is_err());
        assert!(verify_file_sha256(&path, "short").is_err());
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn authenticode_rejects_unsigned_files_and_mismatched_publishers() {
        let unsigned = std::env::temp_dir().join(format!(
            "velum-updater-unsigned-{}.exe",
            uuid::Uuid::new_v4()
        ));
        fs::write(&unsigned, b"MZ-not-a-signed-pe").unwrap();
        assert!(
            verify_authenticode_with_publisher(&unsigned, EXPECTED_AUTHENTICODE_PUBLISHER).is_err()
        );
        let _ = fs::remove_file(&unsigned);

        #[cfg(windows)]
        {
            // PowerShell ships with an embedded Microsoft Authenticode signature on Windows.
            let ps_exe = Path::new(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe");
            if ps_exe.is_file() {
                if let Ok(identity) = inspect_authenticode_identity(ps_exe) {
                    assert!(!identity.display_name.is_empty());
                    assert!(!identity.subject_x500.is_empty());
                    assert!(!identity.issuer_x500.is_empty());
                    assert!(is_valid_sha256(&identity.cert_sha256));
                    assert!(verify_authenticode_with_pin(
                        ps_exe,
                        &AuthenticodePin::RunningExecutable(identity.clone())
                    )
                    .is_ok());
                    assert!(verify_authenticode_with_pin(
                        ps_exe,
                        &AuthenticodePin::CertSha256(identity.cert_sha256.clone())
                    )
                    .is_ok());
                    assert!(verify_authenticode_with_publisher(
                        ps_exe,
                        EXPECTED_AUTHENTICODE_PUBLISHER
                    )
                    .is_err());
                }
            }
        }
    }

    #[test]
    fn authenticode_pin_rejects_cn_only_spoofs_and_enforces_subject_issuer_or_sha() {
        let legit = AuthenticodeIdentity {
            display_name: "Velumix".into(),
            subject_x500: "CN=Velumix, O=Velumix, L=Austin, S=Texas, C=US".into(),
            issuer_x500: "CN=Trusted Code Signing CA, O=Example CA, C=US".into(),
            cert_sha256: VALID_SHA.into(),
        };
        let cn_spoof_no_org = AuthenticodeIdentity {
            display_name: "Velumix".into(),
            subject_x500: "CN=Velumix".into(),
            issuer_x500: "CN=Evil CA, C=ZZ".into(),
            cert_sha256: "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff".into(),
        };
        let cn_spoof_other_org = AuthenticodeIdentity {
            display_name: "Velumix".into(),
            subject_x500: "CN=Velumix, O=Other Corp, C=US".into(),
            issuer_x500: "CN=Trusted Code Signing CA, O=Example CA, C=US".into(),
            cert_sha256: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
        };
        let renewed_same_ca = AuthenticodeIdentity {
            display_name: "Velumix".into(),
            subject_x500: "CN=Velumix, O=Velumix, L=Austin, S=Texas, C=US".into(),
            issuer_x500: "CN=Trusted Code Signing CA, O=Example CA, C=US".into(),
            cert_sha256: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
        };
        let same_subject_diff_issuer = AuthenticodeIdentity {
            display_name: "Velumix".into(),
            subject_x500: "CN=Velumix, O=Velumix, L=Austin, S=Texas, C=US".into(),
            issuer_x500: "CN=Rogue CA, O=Evil, C=ZZ".into(),
            cert_sha256: "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc".into(),
        };

        // PublisherOrg rejects CN-only certs without matching O=.
        let org_pin = AuthenticodePin::PublisherOrg("Velumix".into());
        assert!(check_authenticode_identity(&legit, &org_pin).is_ok());
        assert!(check_authenticode_identity(&cn_spoof_no_org, &org_pin).is_err());
        assert!(check_authenticode_identity(&cn_spoof_other_org, &org_pin).is_err());

        // RunningExecutable accepts exact cert SHA-256 or identical full Subject + Issuer DN.
        let running_pin = AuthenticodePin::RunningExecutable(legit.clone());
        assert!(check_authenticode_identity(&legit, &running_pin).is_ok());
        assert!(check_authenticode_identity(&renewed_same_ca, &running_pin).is_ok());
        assert!(check_authenticode_identity(&same_subject_diff_issuer, &running_pin).is_err());
        assert!(check_authenticode_identity(&cn_spoof_other_org, &running_pin).is_err());

        // CertSha256 accepts only the exact leaf cert hash.
        let sha_pin = AuthenticodePin::CertSha256(VALID_SHA.into());
        assert!(check_authenticode_identity(&legit, &sha_pin).is_ok());
        assert!(check_authenticode_identity(&renewed_same_ca, &sha_pin).is_err());

        // SubjectX500 requires exact full Subject DN (order-independent across Win32/.NET RDN formatting).
        let subj_pin =
            AuthenticodePin::SubjectX500("C=US, ST=Texas, L=Austin, O=Velumix, CN=Velumix".into());
        assert!(check_authenticode_identity(&legit, &subj_pin).is_ok());
        assert!(check_authenticode_identity(&cn_spoof_no_org, &subj_pin).is_err());
        assert!(check_authenticode_identity(&cn_spoof_other_org, &subj_pin).is_err());
    }

    #[test]
    fn ed25519_release_signature_verifies_and_rejects_tampering() {
        use ring::signature::{Ed25519KeyPair, KeyPair};

        // Deterministic RFC 8032 test seed (32 bytes) for unit testing only.
        // Expected pub/sig verified independently with Node.js crypto.sign('ed25519')
        // to guarantee CI <-> Rust wire compatibility.
        let seed = [0x42u8; 32];
        let keypair = Ed25519KeyPair::from_seed_unchecked(&seed).expect("seed keypair");
        let pub_hex = format_sha256_digest(keypair.public_key().as_ref());
        assert_eq!(
            pub_hex,
            "2152f8d19b791d24453242e15f2eab6cb7cffa7b6a5ed30097960e069881db12"
        );

        let msg = ed25519_signing_message("2.27.0", VALID_SHA);
        let sig = keypair.sign(msg.as_bytes());
        let mut sig_hex = String::with_capacity(128);
        for b in sig.as_ref() {
            use std::fmt::Write as _;
            let _ = write!(&mut sig_hex, "{b:02x}");
        }
        assert_eq!(
            sig_hex,
            "e5336e9f2fedf92084f31b0425196b39e81b3a1a644619ba1fddfa092d1cf2d8eac68e4ffd16f29fdf2f3a6f1e705ac9b367edb8b32c38fe3987a58b5811bd0e"
        );
        assert!(is_valid_ed25519_sig(&sig_hex));
        assert_eq!(
            parse_ed25519_sig_text(&format!("{sig_hex}  VelumCodeGPUI-Setup.exe\n")),
            Some(sig_hex.clone())
        );

        // Manifest parses optional ed25519_sig field cleanly.
        let signed_manifest = format!(
            r#"{{"version":"2.27.0","windows_x64":{{"installer_url":"https://github.com/velumix/velum-code-2/releases/download/v2.27.0/VelumCodeGPUI-Setup.exe","sha256":"{VALID_SHA}","ed25519_sig":"{sig_hex}"}}}}"#
        );
        let parsed = parse_latest_manifest(&signed_manifest).expect("signed manifest parses");
        assert_eq!(parsed.ed25519_sig.as_deref(), Some(sig_hex.as_str()));

        // Valid signature passes.
        assert!(
            verify_ed25519_signature_with_pubkey("2.27.0", VALID_SHA, &sig_hex, &pub_hex).is_ok()
        );
        // Leading 'v' normalizes identically.
        assert!(
            verify_ed25519_signature_with_pubkey("v2.27.0", VALID_SHA, &sig_hex, &pub_hex).is_ok()
        );
        // Version tampering fails (blocks replay/downgrade attacks).
        assert!(
            verify_ed25519_signature_with_pubkey("2.28.0", VALID_SHA, &sig_hex, &pub_hex).is_err()
        );
        // SHA-256 tampering fails.
        let other_sha = "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff";
        assert!(
            verify_ed25519_signature_with_pubkey("2.27.0", other_sha, &sig_hex, &pub_hex).is_err()
        );
        // Wrong public key fails.
        assert!(verify_ed25519_signature_with_pubkey(
            "2.27.0",
            VALID_SHA,
            &sig_hex,
            RELEASE_ED25519_PUBLIC_KEY_HEX
        )
        .is_err());
        // Pinned production public key constant is valid 64-hex.
        assert!(is_valid_sha256(expected_ed25519_public_key_hex()));
    }

    #[test]
    fn download_url_restricts_initial_manifest_to_repo_releases_while_redirects_allow_cdn() {
        let release_url =
            "https://github.com/velumix/velum-code-2/releases/download/v2.27.0/VelumCodeGPUI-Setup.exe";
        let cdn_url =
            "https://objects.githubusercontent.com/github-production-release-asset-123/foo";
        let api_url = "https://api.github.com/repos/velumix/velum-code-2/releases/latest";

        assert!(is_allowed_download_url(release_url));
        assert!(!is_allowed_download_url(cdn_url));
        assert!(!is_allowed_download_url(api_url));

        assert!(is_allowed_redirect_url(release_url));
        assert!(is_allowed_redirect_url(cdn_url));
        assert!(is_allowed_redirect_url(api_url));
        assert!(!is_allowed_redirect_url(
            "https://evil.example.com/Setup.exe"
        ));
    }

    #[test]
    fn offline_running_exe_verification_failure_never_downgrades_to_ed25519() {
        let dummy = Path::new("nonexistent-installer.exe");
        let fake_sig = "0".repeat(128);
        let err = verify_installer_signature_with_running(
            dummy,
            "2.27.0",
            VALID_SHA,
            Some(&fake_sig),
            AuthenticodeInspection::VerificationFailed(
                "Update installer failed Windows Authenticode verification (status 0x80092013)."
                    .into(),
            ),
        )
        .expect_err("offline WinVerifyTrust failure on current_exe must fail closed");
        assert!(err.contains("Refusing to downgrade"));
    }
}
