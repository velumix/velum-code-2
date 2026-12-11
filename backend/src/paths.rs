//! Stable filesystem and process identities.
//!
//! Velum Code was previously MuseCode. The bundle identifier
//! (`com.velumix.musecode`) and the configuration-directory override keep
//! their historical names because they identify on-disk state, the updater,
//! Windows notification registration and the Android package. Renaming them
//! would orphan existing installations instead of improving anything the user
//! sees: the product, installer and window titles are already "Velum Code".
//!
//! New tooling should use `VELUM_CODE_CONFIG_DIR`; the legacy
//! `MUSE_CODE_CONFIG_DIR` stays honored for existing scripts and installs.

use std::ffi::OsString;
use std::path::PathBuf;

/// Preferred configuration-directory override for new tooling.
pub const CONFIG_DIR_ENV: &str = "VELUM_CODE_CONFIG_DIR";
/// Historical override, still honored by QA scripts and existing installs.
pub const CONFIG_DIR_ENV_LEGACY: &str = "MUSE_CODE_CONFIG_DIR";

/// Resolve the configuration-directory override. `None` means "use the
/// platform application configuration directory".
pub fn config_dir_override() -> Option<PathBuf> {
    resolve_config_dir(
        std::env::var_os(CONFIG_DIR_ENV),
        std::env::var_os(CONFIG_DIR_ENV_LEGACY),
    )
}

fn resolve_config_dir(preferred: Option<OsString>, legacy: Option<OsString>) -> Option<PathBuf> {
    preferred
        .filter(|value| !value.is_empty())
        .or_else(|| legacy.filter(|value| !value.is_empty()))
        .map(PathBuf::from)
}

/// The per-user configuration base directory the old Tauri shell resolved through the
/// `dirs` crate (`%APPDATA%` on Windows, `$XDG_CONFIG_HOME` or
/// `~/.config` on Linux, `~/Library/Application Support` on macOS).
/// The app identifier is appended by the caller.
pub fn base_config_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Application Support"))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
    }
    #[cfg(not(any(windows, unix)))]
    {
        None
    }
}

/// The per-user local-data base directory the old Tauri shell resolved
/// (`%LOCALAPPDATA%` on Windows, `$XDG_DATA_HOME` or `~/.local/share` on
/// Linux, `~/Library/Application Support` on macOS).
pub fn base_local_data_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("LOCALAPPDATA")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Application Support"))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::env::var_os("XDG_DATA_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share"))
            })
    }
    #[cfg(not(any(windows, unix)))]
    {
        None
    }
}

/// The user's Documents folder (`%USERPROFILE%\Documents` on Windows,
/// `~/Documents` elsewhere).
pub fn document_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
            .filter(|value| !value.is_empty())
            .map(|home| PathBuf::from(home).join("Documents"))
    }
    #[cfg(unix)]
    {
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Documents"))
    }
    #[cfg(not(any(windows, unix)))]
    {
        None
    }
}

/// The per-user cache base directory the old Tauri shell resolved (`%LOCALAPPDATA%` on
/// Windows, `$XDG_CACHE_HOME` or `~/.cache` on Linux,
/// `~/Library/Caches` on macOS). The identifier is appended by the caller.
pub fn base_cache_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("LOCALAPPDATA")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Caches"))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::env::var_os("XDG_CACHE_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
    }
    #[cfg(not(any(windows, unix)))]
    {
        None
    }
}
