//! GPUI shell adapter for the unified GitHub Releases auto-updater in
//! `velum_code_lib::updates`.
//!
//! All manifest parsing, URL/redirect validation, mandatory 64-hex SHA-256
//! verification, Windows Authenticode publisher checks, downloading, and
//! installer launching live in the single backend implementation.

use anyhow::{anyhow, Result};
use std::path::PathBuf;

pub use velum_code_lib::updates::{ReleaseInfo, UpdateCheckResult, RELEASES_PAGE_URL, REPO_SLUG};

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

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

/// Checks GitHub Releases for a newer verified version of VelumCode 2.0 (blocking).
pub fn check_for_updates() -> UpdateCheckResult {
    velum_code_lib::updates::check_for_updates(CURRENT_VERSION)
}

fn updates_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        PathBuf::from(local).join("Velum Code GPUI").join("updates")
    } else {
        std::env::temp_dir().join("velum-code-2-updates")
    }
}

/// Downloads the setup executable, verifies its mandatory 64-hex SHA-256 digest
/// and Windows Authenticode publisher signature, and launches `/quiet /relaunch`.
pub fn download_and_launch_installer(info: &ReleaseInfo) -> Result<PathBuf> {
    let dir = updates_dir();
    let path = velum_code_lib::updates::download_and_verify_installer(
        info,
        &dir,
        CURRENT_VERSION,
        |_, _| {},
    )
    .map_err(|e| anyhow!("{e}"))?;
    velum_code_lib::updates::launch_verified_installer(&path, &info.sha256)
        .map_err(|e| anyhow!("{e}"))?;
    Ok(path)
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
    crate::workspace::open_external_url(target);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delegates_to_unified_backend_updater() {
        assert!(velum_code_lib::updates::is_newer_version("2.0.0", "2.0.1"));
        assert!(velum_code_lib::updates::is_allowed_download_url(
            "https://github.com/velumix/velum-code-2/releases/download/v2.1.0/VelumCodeGPUI-Setup.exe"
        ));
        assert!(!velum_code_lib::updates::is_allowed_download_url(
            "https://evil.example/Setup.exe"
        ));
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(2048), "2 KB");
    }
}
