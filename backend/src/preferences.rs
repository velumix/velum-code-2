//! Device-local UI preferences. Atomic writes leave the previous profile intact
//! on failure; serialization prevents an older slider update winning a race.
use crate::AppHandle;
use serde_json::Value;
use std::{fs, path::PathBuf, sync::Mutex};

const MAX_BYTES: usize = 32768;
pub struct PreferenceStore {
    path: PathBuf,
    access: Mutex<()>,
}
impl PreferenceStore {
    pub(crate) fn load(&self) -> Result<Option<Value>, String> {
        let _guard = self
            .access
            .lock()
            .map_err(|_| "Settings lock unavailable")?;
        self.load_unlocked()
    }
    fn load_unlocked(&self) -> Result<Option<Value>, String> {
        if !self.path.exists() {
            return Ok(None);
        }
        if fs::metadata(&self.path).map_err(|e| e.to_string())?.len() > MAX_BYTES as u64 {
            return Err("Settings file exceeds 32 KB".into());
        }
        let bytes = fs::read(&self.path).map_err(|e| e.to_string())?;
        let profile: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        validate(&profile)?;
        Ok(Some(profile))
    }
    pub(crate) fn update(
        &self,
        edit: impl FnOnce(&mut Value) -> Result<(), String>,
    ) -> Result<(), String> {
        let _guard = self
            .access
            .lock()
            .map_err(|_| "Settings lock unavailable")?;
        let mut profile = self
            .load_unlocked()?
            .unwrap_or_else(|| serde_json::json!({"version": 1, "settings": {}}));
        edit(&mut profile)?;
        validate(&profile)?;
        crate::storage::write_json(&self.path, &profile)
    }
}
fn validate(profile: &Value) -> Result<(), String> {
    if profile.get("version").and_then(Value::as_u64) != Some(1)
        || !profile.get("settings").is_some_and(Value::is_object)
    {
        return Err("Expected a version 1 Velum settings profile".into());
    }
    if serde_json::to_vec_pretty(profile)
        .map_err(|e| e.to_string())?
        .len()
        > MAX_BYTES
    {
        return Err("Settings profile exceeds 32 KB".into());
    }
    Ok(())
}
pub fn setup(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let config = crate::paths::config_dir_override()
        .map(Ok)
        .unwrap_or_else(|| app.path().app_config_dir())?;
    app.manage(PreferenceStore {
        path: config.join("appearance.json"),
        access: Mutex::new(()),
    });
    Ok(())
}
