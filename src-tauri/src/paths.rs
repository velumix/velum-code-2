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
    preferred.or(legacy).map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferred_spelling_wins_and_legacy_still_works() {
        assert_eq!(
            resolve_config_dir(Some("new".into()), Some("old".into())),
            Some(PathBuf::from("new"))
        );
        assert_eq!(
            resolve_config_dir(None, Some("old".into())),
            Some(PathBuf::from("old"))
        );
        assert_eq!(
            resolve_config_dir(Some("new".into()), None),
            Some(PathBuf::from("new"))
        );
        assert_eq!(resolve_config_dir(None, None), None);
    }
}
