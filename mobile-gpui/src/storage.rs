//! Persistent pairing credentials & invite link parser.
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

pub const DEFAULT_USB_URL: &str = "http://127.0.0.1:43827";
pub const DEFAULT_LAN_HINT: &str = "http://192.168.1.x:43828";
pub const DEFAULT_TAILSCALE_HINT: &str = "https://your-pc.ts.net:8443";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SavedConnection {
    pub base_url: String,
    pub token: String,
    pub device_name: String,
    #[serde(default)]
    pub computer_name: String,
    #[serde(default)]
    pub last_session_id: Option<String>,
    #[serde(default)]
    pub theme_id: String,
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

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn extract_invite_code(raw: &str) -> Option<String> {
    for part in raw.split(['?', '#', '&']) {
        if let Some((k, v)) = part.split_once('=') {
            let key = k.trim().to_ascii_lowercase();
            if matches!(
                key.as_str(),
                "invite" | "invitation" | "pair" | "code" | "token"
            ) {
                let cleaned = percent_decode(v.trim());
                let cleaned = cleaned.trim().to_string();
                if !cleaned.is_empty() {
                    return Some(cleaned);
                }
            }
        }
    }
    None
}

/// Normalizes a server base URL (strips trailing slashes, query/fragment, adds http:// if missing).
pub fn normalize_base_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let with_scheme = if trimmed
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
    {
        format!("http://{}", &trimmed[7..])
    } else if trimmed
        .get(..8)
        .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
    {
        format!("https://{}", &trimmed[8..])
    } else {
        format!("http://{trimmed}")
    };
    let no_frag = with_scheme.split('#').next().unwrap_or(&with_scheme);
    let no_query = no_frag.split('?').next().unwrap_or(no_frag);
    // Keep only scheme://host[:port]
    if let Some((scheme, rest)) = no_query.split_once("://") {
        let authority = rest.split('/').next().unwrap_or(rest).trim();
        if authority.is_empty() {
            String::new()
        } else {
            format!("{scheme}://{authority}")
        }
    } else {
        no_query.trim_end_matches('/').to_string()
    }
}

/// Extracts `(base_url, invitation_code)` from a VelumCode deep link
/// (`velum://pair?url=...&pair=TOKEN`), a full invite URL
/// (`https://host:8443/#pair=TOKEN` or `?invite=CODE`), or a plain URL / code.
pub fn parse_invite_paste(raw: &str) -> (Option<String>, Option<String>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (None, None);
    }

    if trimmed
        .get(..8)
        .is_some_and(|p| p.eq_ignore_ascii_case("velum://"))
    {
        let mut found_url: Option<String> = None;
        let mut found_code: Option<String> = None;
        for part in trimmed.split(['?', '#', '&']).skip(1) {
            if let Some((k, v)) = part.split_once('=') {
                let key = k.trim().to_ascii_lowercase();
                let decoded = percent_decode(v.trim());
                let decoded = decoded.trim();
                if decoded.is_empty() {
                    continue;
                }
                if matches!(
                    key.as_str(),
                    "url" | "origin" | "server" | "host" | "base_url"
                ) {
                    if found_code.is_none() {
                        found_code = extract_invite_code(decoded);
                    }
                    let normalized = normalize_base_url(decoded);
                    if !normalized.is_empty() {
                        found_url = Some(normalized);
                    }
                } else if matches!(
                    key.as_str(),
                    "invite" | "invitation" | "pair" | "code" | "token"
                ) && found_code.is_none()
                {
                    found_code = Some(decoded.to_string());
                }
            }
        }
        return (found_url, found_code);
    }

    let has_url = trimmed.contains("://") || trimmed.contains('.') || trimmed.contains(':');
    let found_code = extract_invite_code(trimmed);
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

        let (url2, code2) = parse_invite_paste("http://127.0.0.1:43827/#pair=XYZ789");
        assert_eq!(url2.as_deref(), Some("http://127.0.0.1:43827"));
        assert_eq!(code2.as_deref(), Some("XYZ789"));

        assert_eq!(
            normalize_base_url("192.168.1.42:43828/api/me"),
            "http://192.168.1.42:43828"
        );
    }

    #[test]
    fn parses_velum_deep_links_and_encoded_params() {
        let (url, code) = parse_invite_paste(
            "velum://pair?url=https%3A%2F%2Fbox.tailnet.ts.net%3A8443&pair=SECRET_TOK",
        );
        assert_eq!(url.as_deref(), Some("https://box.tailnet.ts.net:8443"));
        assert_eq!(code.as_deref(), Some("SECRET_TOK"));

        let (url2, code2) =
            parse_invite_paste("velum://pair?url=http://127.0.0.1:43827/%23pair%3DUSB999");
        assert_eq!(url2.as_deref(), Some("http://127.0.0.1:43827"));
        assert_eq!(code2.as_deref(), Some("USB999"));

        let (url3, code3) = parse_invite_paste("PLAIN-TOKEN");
        assert_eq!(url3, None);
        assert_eq!(code3.as_deref(), Some("PLAIN-TOKEN"));
    }

    #[test]
    fn saved_connection_defaults_theme_id_for_legacy_json() {
        let legacy = r#"{"base_url":"http://127.0.0.1:43827","token":"abc","device_name":"Pixel"}"#;
        let parsed: SavedConnection = serde_json::from_str(legacy).expect("legacy json parses");
        assert_eq!(parsed.base_url, DEFAULT_USB_URL);
        assert_eq!(parsed.theme_id, "");
        assert_eq!(parsed.computer_name, "");
        assert_eq!(parsed.last_session_id, None);
    }
}
