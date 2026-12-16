//! GPUI shell adapter for the unified GitHub Releases auto-updater in
//! `velum_code_lib::updates`.
//!
//! All manifest parsing, URL/redirect validation, mandatory 64-hex SHA-256
//! verification, Windows Authenticode publisher checks, downloading, and
//! installer launching live in the single backend implementation.

use std::path::PathBuf;

pub use velum_code_lib::updates::{ReleaseInfo, UpdateCheckResult, RELEASES_PAGE_URL, REPO_SLUG};

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateState {
    Idle,
    Checking,
    UpToDate {
        latest: Option<String>,
    },
    Available(ReleaseInfo),
    Downloading {
        version: String,
        received: u64,
        total: Option<u64>,
    },
    Ready {
        info: ReleaseInfo,
        path: PathBuf,
        prompt: bool,
    },
    Installing {
        version: String,
    },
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

impl UpdateState {
    /// Only an explicit confirmation on a visible prompt may launch setup.
    pub fn restart_candidate(&self) -> Option<(&ReleaseInfo, &std::path::Path)> {
        match self {
            Self::Ready {
                info,
                path,
                prompt: true,
            } => Some((info, path)),
            _ => None,
        }
    }

    pub fn can_check(&self) -> bool {
        matches!(
            self,
            Self::Idle | Self::UpToDate { .. } | Self::Available(_) | Self::Error(_)
        )
    }

    pub fn action_label(&self) -> Option<String> {
        match self {
            Self::Available(info) => Some(format!("Download v{}", info.version)),
            Self::Ready { info, .. } => Some(format!("Review restart for v{}", info.version)),
            _ => None,
        }
    }
}

/// Keep the app usable while the signed installer is staged. Launching it
/// starts the installer's wait-for-exit timer, so defer that until consent.
pub fn stage_installer(
    info: &ReleaseInfo,
    progress: impl FnMut(u64, Option<u64>),
) -> Result<PathBuf, String> {
    velum_code_lib::updates::download_and_verify_installer(
        info,
        &updates_dir(),
        CURRENT_VERSION,
        progress,
    )
}

pub use velum_code_lib::updates::launch_verified_installer;

pub fn download_label(received: u64, total: Option<u64>) -> String {
    match total.filter(|n| *n > 0) {
        Some(n) if received >= n => "Verifying…".into(),
        Some(n) => format!("Downloading {}%", (received as u128 * 100) / n as u128),
        None if received > 0 => format!("Downloading {}", format_size(received)),
        None => "Downloading…".into(),
    }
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
    fn progress_handles_unknown_and_inaccurate_sizes() {
        assert_eq!(download_label(0, None), "Downloading…");
        assert_eq!(download_label(2048, Some(0)), "Downloading 2 KB");
        assert_eq!(download_label(75, Some(100)), "Downloading 75%");
        assert_eq!(download_label(102, Some(100)), "Verifying…");
    }

    #[test]
    fn later_preserves_the_download_but_blocks_restart() {
        let info = ReleaseInfo {
            version: "9.0.0".into(),
            tag: String::new(),
            notes: String::new(),
            release_url: String::new(),
            installer_url: String::new(),
            sha256: String::new(),
            ed25519_sig: None,
            size_bytes: None,
            published_at: None,
        };
        let path = PathBuf::from("staged.exe");
        let mut state = UpdateState::Ready {
            info: info.clone(),
            path: path.clone(),
            prompt: false,
        };
        assert!(!state.can_check());
        assert!(state.action_label().is_some());
        assert!(state.restart_candidate().is_none());
        if let UpdateState::Ready { prompt, .. } = &mut state {
            *prompt = true;
        }
        assert_eq!(state.restart_candidate(), Some((&info, path.as_path())));
    }

    #[test]
    fn busy_states_reject_duplicate_actions_and_errors_allow_retry() {
        for state in [
            UpdateState::Checking,
            UpdateState::Downloading {
                version: "9".into(),
                received: 10,
                total: Some(10),
            },
            UpdateState::Installing {
                version: "9".into(),
            },
        ] {
            assert!(!state.can_check());
            assert!(state.action_label().is_none());
            assert!(state.restart_candidate().is_none());
        }
        let failed = UpdateState::Error("Verification failed".into());
        assert!(failed.can_check());
        assert!(failed.restart_candidate().is_none());
    }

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
