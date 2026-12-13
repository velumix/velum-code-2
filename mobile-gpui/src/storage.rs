//! Persistent pairing credentials & invite link parser.
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SavedConnection {
    pub base_url: String,
    pub token: String,
    pub device_name: String,
    #[serde(default)]
    pub computer_name: String,
    #[serde(default)]
    pub last_session_id: Option<String>,
}

fn config_path() -> Option<PathBuf> {
    let dir = crate::bridge::app_files_dir()?;
    Some(dir.join("velum_mobile_connection.json"))
}

pub fn load_connection() -> Option<SavedConnection> {
    let path = config_path()?;
    let raw = fs::read_to_string(path).ok()?;
    let conn: SavedConnection = serde_json::from_str(&raw).ok()?;
    if conn.base_url.trim().is_empty() || conn.token.trim().is_empty() {
        return None;
    }
    Some(conn)
}

pub fn save_connection(conn: &SavedConnection) {
    if let Some(path) = config_path() {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(conn) {
            let _ = fs::write(path, json);
        }
    }
}

pub fn clear_connection() {
    if let Some(path) = config_path() {
        let _ = fs::remove_file(path);
    }
}

/// Normalizes a server base URL (strips trailing slashes, query/fragment, adds http:// if missing).
pub fn normalize_base_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let with_scheme = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    };
    let no_frag = with_scheme.split('#').next().unwrap_or(&with_scheme);
    let no_query = no_frag.split('?').next().unwrap_or(no_frag);
    // Keep only scheme://host[:port]
    if let Some((scheme, rest)) = no_query.split_once("://") {
        let authority = rest.split('/').next().unwrap_or(rest);
        format!("{scheme}://{authority}")
    } else {
        no_query.trim_end_matches('/').to_string()
    }
}

/// Extracts `(base_url, invitation_code)` from either a full pasted VelumCode
/// remote invite URL (`https://host:port/#invite=CODE` or `?invite=CODE` or `?pair=CODE`)
/// or a plain URL / code.
pub fn parse_invite_paste(raw: &str) -> (Option<String>, Option<String>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (None, None);
    }
    let has_url = trimmed.contains("://") || trimmed.contains('.') || trimmed.contains(':');
    let mut found_code: Option<String> = None;
    for part in trimmed.split(['?', '#', '&']) {
        if let Some((k, v)) = part.split_once('=') {
            let key = k.trim().to_ascii_lowercase();
            if matches!(key.as_str(), "invite" | "invitation" | "pair" | "code" | "token") {
                let cleaned = v.trim().to_string();
                if !cleaned.is_empty() {
                    found_code = Some(cleaned);
                    break;
                }
            }
        }
    }
    if has_url {
        let url = normalize_base_url(trimmed);
        return (if url.is_empty() { None } else { Some(url) }, found_code);
    }
    (None, Some(trimmed.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_invite_links_and_normalizes_origins() {
        let (url, code) =
            parse_invite_paste("https://my-pc.tailnet.ts.net:8443/?invite=ABC-123#top");
        assert_eq!(url.as_deref(), Some("https://my-pc.tailnet.ts.net:8443"));
        assert_eq!(code.as_deref(), Some("ABC-123"));

        let (url2, code2) = parse_invite_paste("http://127.0.0.1:42891/#pair=XYZ789");
        assert_eq!(url2.as_deref(), Some("http://127.0.0.1:42891"));
        assert_eq!(code2.as_deref(), Some("XYZ789"));

        assert_eq!(
            normalize_base_url("192.168.1.42:42891/api/me"),
            "http://192.168.1.42:42891"
        );
    }
}
