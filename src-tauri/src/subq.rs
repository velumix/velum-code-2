//! SubQ API key storage. The key lives in Velum's app-config folder
//! (`subq.json`), never in the repo, logs, or web localStorage. It is passed
//! only to the SubQ bridge process as `SUBQ_API_KEY` at launch.
use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    sync::{LazyLock, Mutex},
};
use tauri::{Manager, State};

static KEY_FILE: LazyLock<Mutex<Option<PathBuf>>> = LazyLock::new(|| Mutex::new(None));

pub struct SubqStore {
    path: PathBuf,
}

#[derive(Clone, Debug, Serialize)]
pub struct KeyStatus {
    pub configured: bool,
    /// "settings" (saved in Velum), "env" (SUBQ_API_KEY), or "none".
    pub source: &'static str,
}

impl Default for KeyStatus {
    fn default() -> Self {
        Self {
            configured: false,
            source: "none",
        }
    }
}

#[derive(Default, Deserialize, Serialize)]
struct KeyFile {
    #[serde(default)]
    api_key: String,
}

pub fn setup(app: &tauri::AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let config = crate::paths::config_dir_override().unwrap_or(app.path().app_config_dir()?);
    let path = config.join("subq.json");
    *KEY_FILE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(path.clone());
    app.manage(SubqStore { path });
    Ok(())
}

/// Path of the saved key file, when setup has run (used by the bridge env).
pub fn key_file() -> Option<PathBuf> {
    KEY_FILE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

fn read_saved_key(path: &PathBuf) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() > 4096 {
        return None;
    }
    let plain = crate::secret::open(&bytes).ok()?;
    let parsed: KeyFile = serde_json::from_slice(&plain).ok()?;
    let key = parsed.api_key.trim().to_string();
    (!key.is_empty()).then_some(key)
}

/// Effective key for a bridge launch: environment wins, then Velum's file.
pub fn effective_key() -> Option<String> {
    #[cfg(test)]
    if let Some(overridden) = TEST_SUBQ_API_KEY.with(|cell| cell.borrow().clone()) {
        return overridden
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty());
    }
    if let Ok(key) = std::env::var("SUBQ_API_KEY") {
        let key = key.trim().to_string();
        if !key.is_empty() {
            return Some(key);
        }
    }
    key_file().and_then(|path| read_saved_key(&path))
}

pub fn key_status() -> KeyStatus {
    #[cfg(test)]
    if let Some(overridden) = TEST_SUBQ_API_KEY.with(|cell| cell.borrow().clone()) {
        if overridden.as_deref().is_some_and(|k| !k.trim().is_empty()) {
            return KeyStatus {
                configured: true,
                source: "env",
            };
        }
        let configured = key_file().and_then(|path| read_saved_key(&path)).is_some();
        return KeyStatus {
            configured,
            source: if configured { "settings" } else { "none" },
        };
    }
    if std::env::var("SUBQ_API_KEY").is_ok_and(|k| !k.trim().is_empty()) {
        return KeyStatus {
            configured: true,
            source: "env",
        };
    }
    let configured = key_file().and_then(|path| read_saved_key(&path)).is_some();
    KeyStatus {
        configured,
        source: if configured { "settings" } else { "none" },
    }
}

#[cfg(test)]
thread_local! {
    static TEST_SUBQ_API_KEY: std::cell::RefCell<Option<Option<String>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub struct TestKeyGuard {
    previous: Option<Option<String>>,
}

#[cfg(test)]
impl Drop for TestKeyGuard {
    fn drop(&mut self) {
        let previous = self.previous.take();
        TEST_SUBQ_API_KEY.with(|cell| {
            *cell.borrow_mut() = previous;
        });
    }
}

/// Thread-local SubQ API key override for parallel tests (avoids mutating
/// process-wide `SUBQ_API_KEY`).
#[cfg(test)]
pub fn with_test_key(key: Option<&str>) -> TestKeyGuard {
    let previous = TEST_SUBQ_API_KEY.with(|cell| cell.borrow_mut().replace(key.map(str::to_owned)));
    TestKeyGuard { previous }
}

fn valid_key(key: &str) -> Result<String, String> {
    let key = key.trim();
    if !(8..=512).contains(&key.len())
        || !key
            .bytes()
            .all(|b| b.is_ascii_graphic() && b != b'"' && b != b'\\')
    {
        return Err("Paste the SubQ API key from console.subq.ai (no spaces or quotes).".into());
    }
    Ok(key.to_string())
}

#[derive(Debug, PartialEq)]
enum ProbeOutcome {
    Valid,
    Invalid,
    Retry(u16),
}

/// `GET /models` is public (it answers 200 with no key at all), so it cannot
/// verify anything. SubQ checks auth before body validation, and a body with
/// `temperature: 2` is rejected with 400 before anything is generated or
/// billed — so that probe separates a live key (400/2xx) from a dead one
/// (401) at zero cost.
fn classify_probe(status: u16) -> ProbeOutcome {
    match status {
        401 => ProbeOutcome::Invalid,
        400 | 402 | 200..=299 => ProbeOutcome::Valid,
        other => ProbeOutcome::Retry(other),
    }
}

fn verify_key(key: &str) -> Result<Vec<String>, String> {
    let base = std::env::var("SUBQ_BASE_URL")
        .unwrap_or_else(|_| "https://api.subq.ai/v1".into())
        .trim_end_matches('/')
        .to_string();
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .map_err(|_| "Could not start the SubQ key check.".to_string())?;
    let probe = client
        .post(format!("{base}/chat/completions"))
        .bearer_auth(key)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(
            serde_json::json!({
                "model": "subq-savant-1.4",
                "messages": [{"role": "user", "content": "key check"}],
                "temperature": 2,
            })
            .to_string(),
        )
        .send()
        .map_err(|_| {
            "Could not reach api.subq.ai to verify the key. Check your connection, then try again."
                .to_string()
        })?;
    match classify_probe(probe.status().as_u16()) {
        ProbeOutcome::Invalid => {
            return Err(
                "SubQ rejected that key (401). Copy a current key from console.subq.ai/api-keys."
                    .into(),
            );
        }
        ProbeOutcome::Retry(status) => {
            return Err(format!(
                "SubQ key check returned HTTP {status}. Try again in a moment."
            ));
        }
        ProbeOutcome::Valid => {}
    }
    let response = client
        .get(format!("{base}/models"))
        .bearer_auth(key)
        .send()
        .map_err(|_| {
            "Could not reach api.subq.ai to verify the key. Check your connection, then try again."
                .to_string()
        })?;
    if !response.status().is_success() {
        return Err(format!(
            "SubQ key check returned HTTP {}. Try again in a moment.",
            response.status().as_u16()
        ));
    }
    let text = response
        .text()
        .map_err(|_| "SubQ returned an unreadable model list.".to_string())?;
    let value: serde_json::Value = serde_json::from_str(&text)
        .map_err(|_| "SubQ returned an unreadable model list.".to_string())?;
    Ok(value["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["id"].as_str().map(str::to_owned))
        .take(20)
        .collect())
}

pub fn save_key_sync(store: &SubqStore, key: &str) -> Result<KeyStatus, String> {
    let key = valid_key(key)?;
    verify_key(&key)?;
    let json = serde_json::to_vec(&KeyFile {
        api_key: key.clone(),
    })
    .map_err(|error| error.to_string())?;
    crate::storage::write_bytes(&store.path, &crate::secret::seal(&json)?)?;
    crate::provider_models::invalidate(crate::providers::Provider::SubQ);
    crate::provider_models::invalidate(crate::providers::Provider::OpenCode);
    Ok(key_status())
}

pub fn clear_key_sync(store: &SubqStore) -> Result<KeyStatus, String> {
    match std::fs::remove_file(&store.path) {
        Ok(()) => {
            crate::provider_models::invalidate(crate::providers::Provider::SubQ);
            crate::provider_models::invalidate(crate::providers::Provider::OpenCode);
            Ok(key_status())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(key_status()),
        Err(error) => Err(format!("Could not remove the saved SubQ key: {error}")),
    }
}

#[tauri::command]
pub fn subq_key_status() -> KeyStatus {
    key_status()
}

#[tauri::command]
pub async fn subq_key_save(state: State<'_, SubqStore>, key: String) -> Result<KeyStatus, String> {
    let key = valid_key(&key)?;
    let path = state.path.clone();
    tauri::async_runtime::spawn_blocking(move || {
        verify_key(&key)?;
        let json = serde_json::to_vec(&KeyFile {
            api_key: key.clone(),
        })
        .map_err(|error| error.to_string())?;
        crate::storage::write_bytes(&path, &crate::secret::seal(&json)?)?;
        Ok::<_, String>(key_status())
    })
    .await
    .map_err(|_| "Could not save the SubQ API key.".to_string())?
}

#[tauri::command]
pub fn subq_key_clear(state: State<'_, SubqStore>) -> Result<KeyStatus, String> {
    match std::fs::remove_file(&state.path) {
        Ok(()) => Ok(key_status()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(key_status()),
        Err(error) => Err(format!("Could not remove the saved SubQ key: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_classification_separates_live_and_dead_keys() {
        assert_eq!(classify_probe(401), ProbeOutcome::Invalid);
        assert_eq!(classify_probe(400), ProbeOutcome::Valid);
        assert_eq!(classify_probe(200), ProbeOutcome::Valid);
        assert_eq!(classify_probe(503), ProbeOutcome::Retry(503));
    }

    #[test]
    fn key_validation_rejects_spaces_and_quotes() {
        assert!(valid_key("sk-subq-test-123").is_ok());
        assert!(valid_key("has space").is_err());
        assert!(valid_key("short").is_err());
        assert!(valid_key("\"quoted-key-123\"").is_err());
    }

    #[test]
    fn saved_key_round_trips_and_oversize_is_ignored() {
        let path = std::env::temp_dir().join(format!("velum-subq-{}.json", uuid::Uuid::new_v4()));
        crate::storage::write_json(
            &path,
            &KeyFile {
                api_key: "sk-subq-test-123".into(),
            },
        )
        .unwrap();
        assert_eq!(read_saved_key(&path).as_deref(), Some("sk-subq-test-123"));
        std::fs::write(&path, vec![b'x'; 5000]).unwrap();
        assert_eq!(read_saved_key(&path), None);
        let _ = std::fs::remove_file(path);
    }

    #[cfg(windows)]
    #[test]
    fn saved_key_is_sealed_at_rest() {
        let path =
            std::env::temp_dir().join(format!("velum-subq-sealed-{}.json", uuid::Uuid::new_v4()));
        let needle = b"sk-subq-sealed-test";
        let json = serde_json::to_vec(&KeyFile {
            api_key: "sk-subq-sealed-test".into(),
        })
        .unwrap();
        crate::storage::write_bytes(&path, &crate::secret::seal(&json).unwrap()).unwrap();
        let raw = std::fs::read(&path).unwrap();
        assert!(
            !raw.windows(needle.len()).any(|window| window == needle),
            "the key must not be stored in plaintext"
        );
        assert_eq!(
            read_saved_key(&path).as_deref(),
            Some("sk-subq-sealed-test")
        );
        let _ = std::fs::remove_file(path);
    }
}
