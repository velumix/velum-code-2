//! Live GitHub Releases metadata loader with graceful Loading / Loaded / Fallback states.
use serde::Deserialize;

pub const REPO_URL: &str = "https://github.com/velumix/velum-code-2";
pub const RELEASES_URL: &str = "https://github.com/velumix/velum-code-2/releases/latest";
pub const RELEASES_ALL_URL: &str = "https://github.com/velumix/velum-code-2/releases";
pub const LICENSE_URL: &str = "https://github.com/velumix/velum-code-2/blob/main/LICENSE";
pub const SECURITY_URL: &str = "https://github.com/velumix/velum-code-2/blob/main/SECURITY.md";
pub const SHORTCUTS_MD_URL: &str =
    "https://github.com/velumix/velum-code-2/blob/main/docs/shortcuts.md";
pub const TOOLCHAINS_MD_URL: &str =
    "https://github.com/velumix/velum-code-2/blob/main/docs/toolchains.md";
pub const ARCHITECTURE_MD_URL: &str =
    "https://github.com/velumix/velum-code-2/blob/main/docs/architecture.md";

#[derive(Clone, Debug)]
pub struct ReleaseInfo {
    pub tag: String,
    pub download_url: String,
    pub release_url: String,
    pub installer_size_mb: Option<String>,
    pub published_date: String,
    pub signed: bool,
    pub notes: Vec<String>,
    pub live: bool,
}

impl ReleaseInfo {
    pub fn fallback() -> Self {
        Self {
            tag: "v2.36.0".to_owned(),
            download_url: RELEASES_URL.to_owned(),
            release_url: RELEASES_URL.to_owned(),
            installer_size_mb: None,
            published_date: "Windows x64 · Per-user installer".to_owned(),
            signed: true,
            notes: vec![
                "Redesigned Hermes-inspired Chats sidebar, framed chat title pill with inline rename, borderless tool/thinking stream, and circular Send/Stop composer.".to_owned(),
                "Native standalone Gojo Roblox Studio sync & Velum Forge B-Rep CAD / Blender 5.2+ Cycles PBR bridge built in.".to_owned(),
                "Native GPUI Android Remote Companion (mobile-gpui) with bearer auth, mid-turn steering, Routines, and Velum Market.".to_owned(),
                "Closed-loop self-improvement, Hermes Obsidian built-in theme, and Ed25519 + SHA-256 verified auto-updater.".to_owned(),
            ],
            live: false,
        }
    }
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: Option<String>,
    html_url: Option<String>,
    published_at: Option<String>,
    body: Option<String>,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    size: u64,
    browser_download_url: String,
}

pub fn parse_release_json(text: &str) -> Option<ReleaseInfo> {
    let rel: GhRelease = serde_json::from_str(text).ok()?;
    let tag = rel.tag_name?.trim().to_owned();
    if tag.is_empty() {
        return None;
    }

    let setup = rel
        .assets
        .iter()
        .find(|a| a.name.to_ascii_lowercase().ends_with(".exe"));
    let signed = rel.assets.iter().any(|a| {
        let low = a.name.to_ascii_lowercase();
        low.ends_with(".sig") || low == "latest.json"
    });
    let installer_size_mb = setup.map(|s| format!("{:.1} MB", s.size as f64 / (1024.0 * 1024.0)));
    let download_url = setup
        .map(|s| s.browser_download_url.clone())
        .unwrap_or_else(|| {
            rel.html_url
                .clone()
                .unwrap_or_else(|| RELEASES_URL.to_owned())
        });
    let release_url = rel.html_url.unwrap_or_else(|| RELEASES_URL.to_owned());
    let published_date = rel
        .published_at
        .as_deref()
        .and_then(|s| s.split('T').next())
        .map(|d| format!("Published {d} · Windows x64"))
        .unwrap_or_else(|| "Windows x64 · Per-user installer".to_owned());

    let mut notes: Vec<String> = rel
        .body
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            let item = trimmed
                .strip_prefix("- ")
                .or_else(|| trimmed.strip_prefix("* "))?;
            let clean = item
                .replace("**", "")
                .replace('`', "")
                .trim()
                .to_owned();
            (!clean.is_empty()).then_some(clean)
        })
        .take(5)
        .collect();
    if notes.is_empty() {
        notes = ReleaseInfo::fallback().notes;
    }

    Some(ReleaseInfo {
        tag,
        download_url,
        release_url,
        installer_size_mb,
        published_date,
        signed,
        notes,
        live: true,
    })
}

#[cfg(target_family = "wasm")]
pub async fn fetch_latest_release() -> Option<ReleaseInfo> {
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;

    let window = web_sys::window()?;
    let opts = web_sys::RequestInit::new();
    opts.set_method("GET");
    opts.set_mode(web_sys::RequestMode::Cors);

    let headers = web_sys::Headers::new().ok()?;
    let _ = headers.set("Accept", "application/vnd.github+json");
    opts.set_headers(&headers);

    let req = web_sys::Request::new_with_str_and_init(
        "https://api.github.com/repos/velumix/velum-code-2/releases/latest",
        &opts,
    )
    .ok()?;
    let resp_val = JsFuture::from(window.fetch_with_request(&req)).await.ok()?;
    let resp: web_sys::Response = resp_val.dyn_into().ok()?;
    if !resp.ok() {
        return None;
    }
    let text_val = JsFuture::from(resp.text().ok()?).await.ok()?;
    let text = text_val.as_string()?;
    parse_release_json(&text)
}

#[cfg(not(target_family = "wasm"))]
pub async fn fetch_latest_release() -> Option<ReleaseInfo> {
    None
}

#[cfg(test)]
mod tests {
    use super::parse_release_json;

    #[test]
    fn parses_github_release_payload() {
        let json = r###"{
            "tag_name": "v2.36.0",
            "html_url": "https://github.com/velumix/velum-code-2/releases/tag/v2.36.0",
            "published_at": "2026-12-13T10:00:00Z",
            "body": "## Changes\n- Added **Hermes** chat redesign\n- Added `mobile-gpui` Android app",
            "assets": [
                {"name": "VelumCodeGPUI-Setup.exe", "size": 52428800, "browser_download_url": "https://example.com/Setup.exe"},
                {"name": "latest.json", "size": 512, "browser_download_url": "https://example.com/latest.json"}
            ]
        }"###;
        let info = parse_release_json(json).expect("valid release");
        assert_eq!(info.tag, "v2.36.0");
        assert_eq!(info.installer_size_mb.as_deref(), Some("50.0 MB"));
        assert!(info.signed);
        assert!(info.live);
        assert_eq!(info.notes.len(), 2);
        assert_eq!(info.notes[0], "Added Hermes chat redesign");
    }
}
