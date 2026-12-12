//! SubQ API key storage. The key lives in Velum's app-config folder
//! (`subq.json`), never in the repo, logs, or web localStorage. It is passed
//! only to the SubQ bridge process as `SUBQ_API_KEY` at launch.
use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    sync::{LazyLock, Mutex},
};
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

pub fn setup(app: &crate::AppHandle) -> Result<(), Box<dyn std::error::Error>> {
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
    if let Ok(key) = std::env::var("SUBQ_API_KEY") {
        let key = key.trim().to_string();
        if !key.is_empty() {
            return Some(key);
        }
    }
    key_file().and_then(|path| read_saved_key(&path))
}

pub fn key_status() -> KeyStatus {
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
