//! Extensions & Plugins manager for VelumCode 2.0 (GPUI).
//!
//! Supports three ecosystems side-by-side:
//! - **Zed Extensions** (`api.zed.dev`): downloads `.tar.gz` packages, extracts
//!   Zed themes (`.json`) into live `gpui-component` + chrome palettes (see
//!   `crate::themes`), and
//!   registers language file associations (`languages/*/config.toml`).
//! - **VS Code Extensions** (`open-vsx.org`): searches Open VSX and installs
//!   `.vsix` archives, converting VS Code JSON/JSONC color themes (colors +
//!   TextMate `tokenColors`) into live `gpui-component` + chrome palettes and
//!   registering `contributes.languages` file associations.
//! - **Velum Plugins** (`velum-plugin.json`): bridged via `crate::backend` so
//!   users can browse, install from GitHub (`owner/repo`), toggle, and remove
//!   Velum command plugins alongside IDE extensions.
use std::collections::HashMap;
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    LazyLock, Mutex, RwLock,
};
use std::time::Duration;

use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tar::Archive;
use zip::ZipArchive;

pub use crate::themes::InstalledTheme;
use crate::themes::{convert_vscode_theme, convert_zed_theme_family, THEME_SCHEMA};

const ZED_API_BASE: &str = "https://api.zed.dev/extensions";
const OPEN_VSX_API_SEARCH: &str = "https://open-vsx.org/api/-/search";
const MAX_ARCHIVE_BYTES: usize = 64 * 1024 * 1024;
const MAX_EXTRACT_FILES: usize = 8192;
const MAX_SINGLE_FILE_BYTES: usize = 4 * 1024 * 1024;
const MAX_TOTAL_EXTRACT_BYTES: usize = 128 * 1024 * 1024;
const EXTENSION_USER_AGENT: &str = concat!(
    "VelumCode-GPUI/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/velumix/velum-code-2)"
);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExtensionSource {
    Zed,
    OpenVsx,
}

impl ExtensionSource {
    pub fn short_badge(self) -> &'static str {
        match self {
            Self::Zed => "ZED",
            Self::OpenVsx => "VSIX",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MarketplaceItem {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub author: String,
    pub source: ExtensionSource,
    pub downloads: u64,
    pub provides: Vec<String>,
    pub repository: String,
    pub download_url: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InstalledIconTheme {
    pub id: String,
    pub name: String,
    pub is_light: bool,
    pub theme_file: String,
    pub base_dir: String,
    pub source: ExtensionSource,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InstalledExtension {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub author: String,
    pub source: ExtensionSource,
    pub enabled: bool,
    pub provides: Vec<String>,
    pub repository: String,
    pub install_dir: String,
    #[serde(default)]
    pub themes: Vec<InstalledTheme>,
    #[serde(default)]
    pub icon_themes: Vec<InstalledIconTheme>,
    #[serde(default)]
    pub file_associations: Vec<(String, String)>,
    #[serde(default)]
    pub snippet_count: usize,
    #[serde(default)]
    pub main_entry: Option<String>,
    /// `themes::THEME_SCHEMA` the `themes` were converted with; older ones are
    /// re-converted from `install_dir` on load.
    #[serde(default)]
    pub theme_schema: u32,
    /// True only after the user explicitly confirmed the code-execution warning
    /// for a runtime (`main_entry`) extension. Legacy registry entries omit this
    /// field and deserialize as `false`, preventing silent auto-activation.
    #[serde(default)]
    pub runtime_approved: bool,
}

impl InstalledExtension {
    /// Returns true only when this extension has a Node.js `main` entrypoint,
    /// is enabled, and was explicitly approved after the code-execution warning.
    pub fn can_activate_runtime(&self) -> bool {
        self.enabled && self.main_entry.is_some() && self.runtime_approved
    }
}

#[derive(Default)]
struct LoadedIconTheme {
    default_file: Option<PathBuf>,
    folder_collapsed: Option<PathBuf>,
    folder_expanded: Option<PathBuf>,
    named_folders_collapsed: HashMap<String, PathBuf>,
    named_folders_expanded: HashMap<String, PathBuf>,
    file_names: HashMap<String, PathBuf>,
    file_suffixes: HashMap<String, PathBuf>,
    language_icons: HashMap<String, PathBuf>,
}

static ACTIVE_ICON_THEME: LazyLock<RwLock<Option<LoadedIconTheme>>> =
    LazyLock::new(|| RwLock::new(None));

/// Resolves an SVG/image icon path for a file using the active icon theme, if any.
pub fn resolve_file_icon(path: &Path) -> Option<PathBuf> {
    let guard = ACTIVE_ICON_THEME.read().ok()?;
    let theme = guard.as_ref()?;
    let file_name = path.file_name()?.to_string_lossy().to_ascii_lowercase();
    if let Some(p) = theme.file_names.get(&file_name) {
        return Some(p.clone());
    }
    // Check compound suffixes first (e.g. `d.ts`, `test.tsx`, `module.css`).
    let mut search = file_name.as_str();
    while let Some(dot) = search.find('.') {
        let suffix = &search[dot + 1..];
        if suffix.is_empty() {
            break;
        }
        if let Some(p) = theme.file_suffixes.get(suffix) {
            return Some(p.clone());
        }
        search = suffix;
    }
    let lang = crate::languages::detect_for_path(path, None);
    if lang.id != "plain" {
        if let Some(p) = theme.language_icons.get(lang.id) {
            return Some(p.clone());
        }
        if let Some(p) = theme.file_suffixes.get(lang.id) {
            return Some(p.clone());
        }
    }
    theme.default_file.clone()
}

/// Resolves an SVG/image icon path for a folder using the active icon theme, if any.
pub fn resolve_folder_icon(name: &str, expanded: bool) -> Option<PathBuf> {
    let guard = ACTIVE_ICON_THEME.read().ok()?;
    let theme = guard.as_ref()?;
    let lower = name.to_ascii_lowercase();
    if expanded {
        if let Some(p) = theme.named_folders_expanded.get(&lower) {
            return Some(p.clone());
        }
        if let Some(p) = theme.named_folders_collapsed.get(&lower) {
            return Some(p.clone());
        }
        theme
            .folder_expanded
            .clone()
            .or_else(|| theme.folder_collapsed.clone())
    } else {
        if let Some(p) = theme.named_folders_collapsed.get(&lower) {
            return Some(p.clone());
        }
        theme.folder_collapsed.clone()
    }
}

pub fn find_installed_icon_theme<'a>(
    installed: &'a [InstalledExtension],
    icon_theme_id: &str,
) -> Option<&'a InstalledIconTheme> {
    installed
        .iter()
        .filter(|ext| ext.enabled)
        .flat_map(|ext| ext.icon_themes.iter())
        .find(|t| t.id == icon_theme_id)
}

/// Activates (or clears when `None`) the global icon theme used by Explorer,
/// Editor tabs, and Quick Open. Returns how many icons resolved on disk.
pub fn set_active_icon_theme(theme: Option<&InstalledIconTheme>) -> Result<usize, String> {
    let loaded = match theme {
        None => None,
        Some(spec) => {
            let parsed = load_icon_theme_from_disk(spec)?;
            let count = parsed.file_suffixes.len()
                + parsed.file_names.len()
                + parsed.named_folders_collapsed.len()
                + usize::from(parsed.default_file.is_some())
                + usize::from(parsed.folder_collapsed.is_some());
            if let Ok(mut guard) = ACTIVE_ICON_THEME.write() {
                *guard = Some(parsed);
            }
            return Ok(count);
        }
    };
    if let Ok(mut guard) = ACTIVE_ICON_THEME.write() {
        *guard = loaded;
    }
    Ok(0)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct RegistryFile {
    extensions: Vec<InstalledExtension>,
}

/// Root folder for installed Zed / VS Code extensions:
/// `%LOCALAPPDATA%\Velum Code GPUI\extensions` on Windows.
pub fn extensions_root() -> PathBuf {
    #[cfg(windows)]
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        return PathBuf::from(local)
            .join("Velum Code GPUI")
            .join("extensions");
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("velum-code-gpui")
            .join("extensions");
    }
    std::env::temp_dir().join("velum-code-gpui-extensions")
}

fn registry_path_in(root: &Path) -> PathBuf {
    root.join("registry.json")
}

pub fn load_installed() -> Vec<InstalledExtension> {
    load_installed_from_root(&extensions_root()).unwrap_or_default()
}

fn load_installed_from_root(root: &Path) -> Result<Vec<InstalledExtension>, String> {
    load_installed_from_root_inner(root, true)
}

fn load_installed_from_root_no_persist(root: &Path) -> Result<Vec<InstalledExtension>, String> {
    load_installed_from_root_inner(root, false)
}

fn load_installed_from_root_inner(
    root: &Path,
    persist_migration: bool,
) -> Result<Vec<InstalledExtension>, String> {
    let path = registry_path_in(root);
    let raw = match fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => {
            return Err(format!(
                "Failed to read extensions registry {}: {err}",
                path.display()
            ))
        }
    };
    let mut reg = serde_json::from_str::<RegistryFile>(&raw)
        .map_err(|err| format!("Extensions registry is corrupt ({}): {err}", path.display()))?;
    let mut upgraded = false;
    for ext in &mut reg.extensions {
        if ext.theme_schema < THEME_SCHEMA {
            let dir = Path::new(&ext.install_dir);
            if !ext.themes.is_empty() && dir.is_dir() {
                let fresh = match ext.source {
                    ExtensionSource::Zed => inspect_zed_extension(&ext.id, dir).themes,
                    ExtensionSource::OpenVsx => inspect_vscode_extension(&ext.id, dir).themes,
                };
                // Keep the old conversion if the files no longer convert.
                if !fresh.is_empty() {
                    ext.themes = fresh;
                }
            }
            ext.theme_schema = THEME_SCHEMA;
            upgraded = true;
        }
        if ext.icon_themes.is_empty() && Path::new(&ext.install_dir).is_dir() {
            let found = match ext.source {
                ExtensionSource::Zed => scan_zed_icon_themes(&ext.id, Path::new(&ext.install_dir)),
                ExtensionSource::OpenVsx => {
                    scan_vscode_icon_themes(&ext.id, Path::new(&ext.install_dir))
                }
            };
            if !found.is_empty() {
                ext.icon_themes = found;
                if !ext.provides.iter().any(|p| p == "icon-themes") {
                    ext.provides.push("icon-themes".into());
                }
                upgraded = true;
            }
        }
        if ext.source == ExtensionSource::OpenVsx
            && ext.main_entry.is_none()
            && Path::new(&ext.install_dir).is_dir()
        {
            if let Some(main) = scan_vscode_main_entry(Path::new(&ext.install_dir)) {
                ext.main_entry = Some(main);
                ext.enabled = false;
                ext.runtime_approved = false;
                if !ext.provides.iter().any(|p| p == "runtime") {
                    ext.provides.push("runtime".into());
                }
                upgraded = true;
            }
        }
        // Fail closed for pre-fix legacy registry entries that stored `enabled: true`
        // for a runtime extension before explicit code-execution consent existed.
        if ext.main_entry.is_some() && ext.enabled && !ext.runtime_approved {
            ext.enabled = false;
            if !ext.provides.iter().any(|p| p == "runtime") {
                ext.provides.push("runtime".into());
            }
            upgraded = true;
        }
    }
    reg.extensions.sort_by(|a, b| a.name.cmp(&b.name));
    if upgraded && persist_migration {
        let _guard = REGISTRY_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        save_installed_to_root_unlocked(root, &reg.extensions)?;
    }
    Ok(reg.extensions)
}

static REGISTRY_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));
static REGISTRY_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Matches Google Colab whether installed from Colab Hub (`google.colab`) or
/// Open VSX (`vsx:Google.colab`).
pub fn is_google_colab_id(id: &str) -> bool {
    id.eq_ignore_ascii_case("google.colab") || id.eq_ignore_ascii_case("vsx:google.colab")
}

fn save_installed_to_root_unlocked(root: &Path, list: &[InstalledExtension]) -> Result<(), String> {
    fs::create_dir_all(root).map_err(|e| format!("Could not create extensions folder: {e}"))?;
    let payload = serde_json::to_string_pretty(&RegistryFile {
        extensions: list.to_vec(),
    })
    .map_err(|e| format!("Failed to serialize extensions registry: {e}"))?;
    let seq = REGISTRY_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = root.join(format!("registry.{}.{seq}.tmp", std::process::id()));
    fs::write(&tmp, payload).map_err(|e| format!("Failed to write registry: {e}"))?;
    let dest = registry_path_in(root);
    let mut last_err = None;
    for _ in 0..5 {
        match fs::rename(&tmp, &dest) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_err = Some(e);
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
    let _ = fs::remove_file(&tmp);
    Err(format!(
        "Failed to save registry: {}",
        last_err.map(|e| e.to_string()).unwrap_or_default()
    ))
}

/// Collects all active file associations from enabled extensions and pushes
/// them into `crate::languages`.
pub fn sync_language_associations(installed: &[InstalledExtension]) {
    let mut pairs = Vec::new();
    for ext in installed.iter().filter(|e| e.enabled) {
        pairs.extend(ext.file_associations.iter().cloned());
    }
    crate::languages::set_extension_associations(pairs);
}

/// Finds an enabled installed theme by its `id` (`ext_id::theme_name`).
pub fn find_installed_theme<'a>(
    installed: &'a [InstalledExtension],
    theme_id: &str,
) -> Option<&'a InstalledTheme> {
    installed
        .iter()
        .filter(|ext| ext.enabled)
        .flat_map(|ext| ext.themes.iter())
        .find(|t| t.id == theme_id)
}

fn set_extension_enabled_in_root(
    root: &Path,
    id: &str,
    enabled: bool,
    approve_runtime: bool,
) -> Result<Vec<InstalledExtension>, String> {
    let _guard = REGISTRY_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut list = load_installed_from_root_no_persist(root)?;
    let Some(item) = list.iter_mut().find(|e| e.id == id) else {
        return Err("Extension is not installed.".into());
    };
    if enabled && item.main_entry.is_some() && !approve_runtime {
        return Err(
            "Runtime extensions require explicit code-execution approval before enabling.".into(),
        );
    }
    item.enabled = enabled;
    item.runtime_approved = enabled && item.main_entry.is_some() && approve_runtime;
    save_installed_to_root_unlocked(root, &list)?;
    drop(_guard);
    Ok(list)
}

pub fn toggle_extension(id: &str, enabled: bool) -> Result<Vec<InstalledExtension>, String> {
    let list = set_extension_enabled_in_root(&extensions_root(), id, enabled, false)?;
    sync_language_associations(&list);
    Ok(list)
}

pub fn approve_and_enable_runtime_extension(id: &str) -> Result<Vec<InstalledExtension>, String> {
    let list = set_extension_enabled_in_root(&extensions_root(), id, true, true)?;
    sync_language_associations(&list);
    Ok(list)
}

pub fn uninstall_extension(id: &str) -> Result<Vec<InstalledExtension>, String> {
    let root = extensions_root();
    let _guard = REGISTRY_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut list = load_installed_from_root_no_persist(&root)?;
    let Some(pos) = list.iter().position(|e| e.id == id) else {
        return Err("Extension is not installed.".into());
    };
    let removed = list.remove(pos);
    let dir = PathBuf::from(&removed.install_dir);
    // Save registry first so a save failure does not leave a dangling record removed from disk.
    save_installed_to_root_unlocked(&root, &list)?;
    drop(_guard);
    if dir.starts_with(&root) && dir.exists() {
        fs::remove_dir_all(&dir)
            .map_err(|e| format!("Failed to remove extension files {}: {e}", dir.display()))?;
    }
    sync_language_associations(&list);
    Ok(list)
}

fn http_client() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(25))
        .user_agent(EXTENSION_USER_AGENT)
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))
}

fn http_client_for_download(source: ExtensionSource) -> Result<reqwest::blocking::Client, String> {
    let redirect = reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.error("Too many redirects while downloading extension.");
        }
        if let Err(reason) = validate_download_url(attempt.url().as_str(), source) {
            return attempt.error(reason);
        }
        attempt.follow()
    });
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(60))
        .user_agent(EXTENSION_USER_AGENT)
        .redirect(redirect)
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))
}

fn url_encode_query(q: &str) -> String {
    let mut out = String::with_capacity(q.len());
    for b in q.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push_str("%20"),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// Searches the official Zed Extensions Registry (`api.zed.dev/extensions`).
pub fn search_zed(query: &str) -> Result<Vec<MarketplaceItem>, String> {
    let client = http_client()?;
    let trimmed = query.trim();
    let url = if trimmed.is_empty() {
        format!("{ZED_API_BASE}?max_schema_version=1")
    } else {
        format!(
            "{ZED_API_BASE}?max_schema_version=1&filter={}",
            url_encode_query(trimmed)
        )
    };
    let resp = client
        .get(&url)
        .send()
        .map_err(|e| format!("Zed registry unreachable: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Zed registry returned HTTP {}", resp.status()));
    }
    let body = resp
        .text()
        .map_err(|e| format!("Failed reading Zed registry: {e}"))?;
    parse_zed_search(&body)
}

pub fn parse_zed_search(body: &str) -> Result<Vec<MarketplaceItem>, String> {
    let root: Value =
        serde_json::from_str(body).map_err(|e| format!("Invalid JSON from Zed registry: {e}"))?;
    let Some(arr) = root.get("data").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut items = Vec::new();
    for entry in arr.iter().take(40) {
        let Some(id) = entry.get("id").and_then(Value::as_str) else {
            continue;
        };
        let version = entry
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or("0.0.0")
            .to_owned();
        let name = entry
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(id)
            .to_owned();
        let description = entry
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let author = entry
            .get("authors")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(Value::as_str)
            .unwrap_or("Zed Community")
            .split('<')
            .next()
            .unwrap_or("Zed Community")
            .trim()
            .to_owned();
        let repository = entry
            .get("repository")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let downloads = entry
            .get("download_count")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let provides = entry
            .get("provides")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let download_url = format!("{ZED_API_BASE}/{id}/{version}/download");
        items.push(MarketplaceItem {
            id: format!("zed:{id}"),
            name,
            version,
            description,
            author,
            source: ExtensionSource::Zed,
            downloads,
            provides,
            repository,
            download_url,
        });
    }
    Ok(items)
}

/// Searches the Open VSX Registry (VS Code-compatible `.vsix` marketplace).
pub fn search_open_vsx(
    query: &str,
    category: Option<&str>,
) -> Result<Vec<MarketplaceItem>, String> {
    let client = http_client()?;
    let trimmed = query.trim();
    let mut url = format!(
        "{OPEN_VSX_API_SEARCH}?size=28&sortBy=downloadCount&sortOrder=desc&query={}",
        url_encode_query(if trimmed.is_empty() { "theme" } else { trimmed })
    );
    if let Some(cat) = category.filter(|c| !c.is_empty()) {
        url.push_str("&category=");
        url.push_str(&url_encode_query(cat));
    }
    let resp = client
        .get(&url)
        .send()
        .map_err(|e| format!("Open VSX unreachable: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Open VSX returned HTTP {}", resp.status()));
    }
    let body = resp
        .text()
        .map_err(|e| format!("Failed reading Open VSX: {e}"))?;
    parse_open_vsx_search(&body)
}

pub fn parse_open_vsx_search(body: &str) -> Result<Vec<MarketplaceItem>, String> {
    let root: Value =
        serde_json::from_str(body).map_err(|e| format!("Invalid JSON from Open VSX: {e}"))?;
    let Some(arr) = root.get("extensions").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut items = Vec::new();
    for entry in arr.iter().take(40) {
        let Some(ns) = entry.get("namespace").and_then(Value::as_str) else {
            continue;
        };
        let Some(ext_name) = entry.get("name").and_then(Value::as_str) else {
            continue;
        };
        let download_url = entry
            .get("files")
            .and_then(|f| f.get("download"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if download_url.is_empty() {
            continue;
        }
        let display = entry
            .get("displayName")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(ext_name)
            .to_owned();
        let version = entry
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or("0.0.0")
            .to_owned();
        let description = entry
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let downloads = entry
            .get("downloadCount")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let repository = entry
            .get("repository")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let mut provides = Vec::new();
        if let Some(cats) = entry.get("categories").and_then(Value::as_array) {
            for c in cats.iter().filter_map(Value::as_str) {
                let lower = c.to_ascii_lowercase();
                if lower.contains("theme") {
                    provides.push("themes".into());
                } else if lower.contains("language") {
                    provides.push("languages".into());
                } else if lower.contains("snippet") {
                    provides.push("snippets".into());
                } else if lower.contains("linter") || lower.contains("formatter") {
                    provides.push(lower);
                }
            }
        }
        if provides.is_empty() {
            provides.push("vsix".into());
        }
        provides.sort();
        provides.dedup();
        items.push(MarketplaceItem {
            id: format!("vsx:{ns}.{ext_name}"),
            name: display,
            version,
            description,
            author: ns.to_owned(),
            source: ExtensionSource::OpenVsx,
            downloads,
            provides,
            repository,
            download_url,
        });
    }
    Ok(items)
}

fn validate_download_url(url: &str, source: ExtensionSource) -> Result<(), String> {
    let parsed =
        reqwest::Url::parse(url).map_err(|_| format!("Invalid extension download URL: {url}"))?;
    if parsed.scheme() != "https" {
        return Err("Refusing non-HTTPS extension download URL.".into());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() || parsed.port().is_some() {
        return Err(format!(
            "Refusing extension download URL with credentials or custom port: {url}"
        ));
    }
    let host = parsed.host_str().unwrap_or("");
    let allowed = match source {
        ExtensionSource::Zed => matches!(
            host,
            "api.zed.dev"
                | "github.com"
                | "objects.githubusercontent.com"
                | "release-assets.githubusercontent.com"
                | "github-releases.githubusercontent.com"
                | "codeload.github.com"
        ),
        ExtensionSource::OpenVsx => matches!(
            host,
            "open-vsx.org" | "cdn.open-vsx.org" | "openvsxorg.blob.core.windows.net"
        ),
    };
    if !allowed {
        return Err(format!("Untrusted extension download host: {url}"));
    }
    Ok(())
}

fn download_bounded(url: &str, source: ExtensionSource) -> Result<Vec<u8>, String> {
    let client = http_client_for_download(source)?;
    let resp = client
        .get(url)
        .send()
        .map_err(|e| format!("Download failed: {e}"))?;
    validate_download_url(resp.url().as_str(), source)?;
    if !resp.status().is_success() {
        return Err(format!("Download returned HTTP {}", resp.status()));
    }
    let mut bytes = Vec::new();
    resp.take((MAX_ARCHIVE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Failed reading archive: {e}"))?;
    if bytes.len() > MAX_ARCHIVE_BYTES {
        return Err("Extension archive exceeds the 64 MiB safety limit.".into());
    }
    Ok(bytes)
}

fn sanitize_rel_path(raw: &Path) -> Option<PathBuf> {
    let mut clean = PathBuf::new();
    for comp in raw.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(part) => {
                let s = part.to_string_lossy();
                if s.contains(':') || s.contains('\0') {
                    return None;
                }
                clean.push(part);
            }
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if clean.as_os_str().is_empty() {
        None
    } else {
        Some(clean)
    }
}

fn safe_folder_slug(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect()
}

/// Downloads, extracts, converts themes/language associations, and registers
/// an extension from either the Zed Registry or Open VSX.
pub fn install_marketplace_item(
    item: &MarketplaceItem,
) -> Result<(InstalledExtension, Vec<InstalledExtension>), String> {
    validate_download_url(&item.download_url, item.source)?;
    let archive_bytes = download_bounded(&item.download_url, item.source)?;

    let root = extensions_root();
    fs::create_dir_all(&root).map_err(|e| format!("Failed to create extensions dir: {e}"))?;
    let target_dir = root.join(safe_folder_slug(&item.id));
    let staging_dir = root.join(format!(
        ".{}.staging-{}",
        safe_folder_slug(&item.id),
        std::process::id()
    ));
    let backup_dir = root.join(format!(
        ".{}.backup-{}",
        safe_folder_slug(&item.id),
        std::process::id()
    ));
    if staging_dir.exists() {
        let _ = fs::remove_dir_all(&staging_dir);
    }
    if backup_dir.exists() {
        let _ = fs::remove_dir_all(&backup_dir);
    }
    fs::create_dir_all(&staging_dir).map_err(|e| format!("Failed to create staging dir: {e}"))?;

    let assets = match item.source {
        ExtensionSource::Zed => {
            if let Err(err) = extract_tar_gz(&archive_bytes, &staging_dir) {
                let _ = fs::remove_dir_all(&staging_dir);
                return Err(err);
            }
            inspect_zed_extension(&item.id, &staging_dir)
        }
        ExtensionSource::OpenVsx => {
            if let Err(err) = extract_zip(&archive_bytes, &staging_dir) {
                let _ = fs::remove_dir_all(&staging_dir);
                return Err(err);
            }
            inspect_vscode_extension(&item.id, &staging_dir)
        }
    };
    let installed = build_installed_extension(item, &target_dir, assets);

    let _guard = REGISTRY_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut list = load_installed_from_root_no_persist(&root)?;

    let had_existing = target_dir.exists();
    if had_existing {
        fs::rename(&target_dir, &backup_dir).map_err(|e| {
            let _ = fs::remove_dir_all(&staging_dir);
            format!(
                "Failed to back up existing extension {}: {e}",
                target_dir.display()
            )
        })?;
    }
    if let Err(err) = fs::rename(&staging_dir, &target_dir) {
        if had_existing {
            let _ = fs::rename(&backup_dir, &target_dir);
        }
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(format!(
            "Failed to activate staged extension {}: {err}",
            target_dir.display()
        ));
    }

    list.retain(|existing| existing.id != installed.id);
    list.push(installed.clone());
    list.sort_by(|a, b| a.name.cmp(&b.name));
    if let Err(err) = save_installed_to_root_unlocked(&root, &list) {
        // Roll back filesystem swap.
        let _ = fs::remove_dir_all(&target_dir);
        if had_existing {
            let _ = fs::rename(&backup_dir, &target_dir);
        } else {
            let _ = fs::remove_dir_all(&target_dir);
        }
        return Err(err);
    }
    drop(_guard);
    if backup_dir.exists() {
        let _ = fs::remove_dir_all(&backup_dir);
    }
    sync_language_associations(&list);
    Ok((installed, list))
}

fn build_installed_extension(
    item: &MarketplaceItem,
    target_dir: &Path,
    assets: ExtensionAssets,
) -> InstalledExtension {
    let ExtensionAssets {
        themes,
        icon_themes,
        file_associations,
        snippet_count,
        main_entry,
    } = assets;

    let mut provides = item.provides.clone();
    if !themes.is_empty() && !provides.iter().any(|p| p == "themes") {
        provides.push("themes".into());
    }
    if !icon_themes.is_empty() && !provides.iter().any(|p| p == "icon-themes") {
        provides.push("icon-themes".into());
    }
    if !file_associations.is_empty() && !provides.iter().any(|p| p == "languages") {
        provides.push("languages".into());
    }
    if snippet_count > 0 && !provides.iter().any(|p| p == "snippets") {
        provides.push("snippets".into());
    }
    let has_runtime = main_entry.is_some();
    if has_runtime && !provides.iter().any(|p| p == "runtime") {
        provides.push("runtime".into());
    }

    InstalledExtension {
        id: item.id.clone(),
        name: item.name.clone(),
        version: item.version.clone(),
        description: item.description.clone(),
        author: item.author.clone(),
        source: item.source,
        // Extensions with a Node.js `main` entrypoint execute unsandboxed code
        // via `require()` in the Extension Host and must stay disabled until
        // the user explicitly acknowledges the warning and enables them.
        enabled: !has_runtime,
        provides,
        repository: item.repository.clone(),
        install_dir: target_dir.display().to_string(),
        themes,
        icon_themes,
        file_associations,
        snippet_count,
        main_entry,
        theme_schema: THEME_SCHEMA,
        runtime_approved: false,
    }
}

fn extract_tar_gz(bytes: &[u8], dest: &Path) -> Result<(), String> {
    extract_tar_gz_with_limits(
        bytes,
        dest,
        MAX_EXTRACT_FILES,
        MAX_SINGLE_FILE_BYTES,
        MAX_TOTAL_EXTRACT_BYTES,
    )
}

fn extract_tar_gz_with_limits(
    bytes: &[u8],
    dest: &Path,
    max_files: usize,
    max_single_file: usize,
    max_total_bytes: usize,
) -> Result<(), String> {
    let gz = GzDecoder::new(Cursor::new(bytes));
    let mut archive = Archive::new(gz);
    let entries = archive
        .entries()
        .map_err(|e| format!("Invalid tar.gz archive: {e}"))?;
    let mut count = 0usize;
    let mut total_bytes = 0usize;
    for entry in entries {
        let entry = entry.map_err(|e| format!("Corrupt tar entry: {e}"))?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        count += 1;
        if count > max_files {
            return Err(format!(
                "Extension archive exceeds the {max_files}-file extraction limit."
            ));
        }
        if entry.size() as usize > max_single_file {
            return Err(format!(
                "Extension archive contains a file exceeding the {} MiB per-file limit.",
                (max_single_file / (1024 * 1024)).max(1)
            ));
        }
        let Ok(raw_path) = entry.path() else {
            continue;
        };
        let Some(rel) = sanitize_rel_path(&raw_path) else {
            continue;
        };
        let out_path = dest.join(rel);
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                format!(
                    "Failed creating extension directory {}: {e}",
                    parent.display()
                )
            })?;
        }
        let mut buf = Vec::new();
        entry
            .take((max_single_file + 1) as u64)
            .read_to_end(&mut buf)
            .map_err(|e| format!("Failed reading tar entry {}: {e}", out_path.display()))?;
        if buf.len() > max_single_file {
            return Err("Extension archive entry exceeds per-file extraction size limit.".into());
        }
        total_bytes = total_bytes
            .checked_add(buf.len())
            .ok_or_else(|| "Extension extracted size overflow.".to_owned())?;
        if total_bytes > max_total_bytes {
            return Err(format!(
                "Extension archive exceeds the {} MiB total extracted size limit.",
                (max_total_bytes / (1024 * 1024)).max(1)
            ));
        }
        fs::write(&out_path, &buf)
            .map_err(|e| format!("Failed writing extracted file {}: {e}", out_path.display()))?;
    }
    Ok(())
}

fn extract_zip(bytes: &[u8], dest: &Path) -> Result<(), String> {
    extract_zip_with_limits(
        bytes,
        dest,
        MAX_EXTRACT_FILES,
        MAX_SINGLE_FILE_BYTES,
        MAX_TOTAL_EXTRACT_BYTES,
    )
}

fn extract_zip_with_limits(
    bytes: &[u8],
    dest: &Path,
    max_files: usize,
    max_single_file: usize,
    max_total_bytes: usize,
) -> Result<(), String> {
    let mut archive =
        ZipArchive::new(Cursor::new(bytes)).map_err(|e| format!("Invalid .vsix archive: {e}"))?;
    if archive.len() > max_files {
        return Err(format!(
            "Extension archive exceeds the {max_files}-file extraction limit."
        ));
    }
    let mut total_bytes = 0usize;
    for i in 0..archive.len() {
        let file = archive
            .by_index(i)
            .map_err(|e| format!("Corrupt .vsix entry at index {i}: {e}"))?;
        if file.is_dir() {
            continue;
        }
        if file.size() as usize > max_single_file {
            return Err(format!(
                "Extension archive contains a file exceeding the {} MiB per-file limit.",
                (max_single_file / (1024 * 1024)).max(1)
            ));
        }
        let Some(enclosed) = file.enclosed_name() else {
            continue;
        };
        let Some(rel) = sanitize_rel_path(&enclosed) else {
            continue;
        };
        let out_path = dest.join(rel);
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                format!(
                    "Failed creating extension directory {}: {e}",
                    parent.display()
                )
            })?;
        }
        let mut buf = Vec::new();
        file.take((max_single_file + 1) as u64)
            .read_to_end(&mut buf)
            .map_err(|e| format!("Failed reading .vsix entry {}: {e}", out_path.display()))?;
        if buf.len() > max_single_file {
            return Err("Extension archive entry exceeds per-file extraction size limit.".into());
        }
        total_bytes = total_bytes
            .checked_add(buf.len())
            .ok_or_else(|| "Extension extracted size overflow.".to_owned())?;
        if total_bytes > max_total_bytes {
            return Err(format!(
                "Extension archive exceeds the {} MiB total extracted size limit.",
                (max_total_bytes / (1024 * 1024)).max(1)
            ));
        }
        fs::write(&out_path, &buf)
            .map_err(|e| format!("Failed writing extracted file {}: {e}", out_path.display()))?;
    }
    Ok(())
}

#[derive(Default)]
struct ExtensionAssets {
    themes: Vec<InstalledTheme>,
    icon_themes: Vec<InstalledIconTheme>,
    file_associations: Vec<(String, String)>,
    snippet_count: usize,
    main_entry: Option<String>,
}

fn inspect_zed_extension(ext_id: &str, dir: &Path) -> ExtensionAssets {
    let mut themes = Vec::new();
    let themes_dir = dir.join("themes");
    if let Ok(entries) = fs::read_dir(&themes_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("json"))
            {
                if let Ok(raw) = fs::read_to_string(&path) {
                    themes.extend(convert_zed_theme_family(ext_id, &raw));
                }
            }
        }
    }

    let icon_themes = scan_zed_icon_themes(ext_id, dir);

    let mut associations = Vec::new();
    let langs_dir = dir.join("languages");
    if let Ok(entries) = fs::read_dir(&langs_dir) {
        for entry in entries.flatten() {
            let cfg_path = entry.path().join("config.toml");
            if let Ok(raw) = fs::read_to_string(&cfg_path) {
                associations.extend(parse_zed_language_config(&raw));
            }
        }
    }

    ExtensionAssets {
        themes,
        icon_themes,
        file_associations: associations,
        snippet_count: 0,
        main_entry: None,
    }
}

fn scan_zed_icon_themes(ext_id: &str, dir: &Path) -> Vec<InstalledIconTheme> {
    let mut out = Vec::new();
    let icons_dir = dir.join("icon_themes");
    let Ok(entries) = fs::read_dir(&icons_dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("json"))
        {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let cleaned = strip_jsonc(&raw);
        let Ok(doc) = serde_json::from_str::<Value>(&cleaned) else {
            continue;
        };
        if let Some(themes) = doc.get("themes").and_then(Value::as_array) {
            for t in themes.iter().take(12) {
                let Some(name) = t.get("name").and_then(Value::as_str) else {
                    continue;
                };
                let is_light = t
                    .get("appearance")
                    .and_then(Value::as_str)
                    .is_some_and(|a| a.eq_ignore_ascii_case("light"));
                out.push(InstalledIconTheme {
                    id: format!("{ext_id}::icon::{name}"),
                    name: name.to_owned(),
                    is_light,
                    theme_file: path.display().to_string(),
                    base_dir: dir.display().to_string(),
                    source: ExtensionSource::Zed,
                });
            }
        }
    }
    out
}

fn scan_vscode_icon_themes(ext_id: &str, dir: &Path) -> Vec<InstalledIconTheme> {
    let ext_root = if dir.join("extension").join("package.json").is_file() {
        dir.join("extension")
    } else {
        dir.to_path_buf()
    };
    let Ok(pkg_raw) = fs::read_to_string(ext_root.join("package.json")) else {
        return Vec::new();
    };
    let Ok(pkg) = serde_json::from_str::<Value>(&pkg_raw) else {
        return Vec::new();
    };
    let Some(defs) = pkg
        .get("contributes")
        .and_then(|c| c.get("iconThemes"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for def in defs.iter().take(12) {
        let label = def
            .get("label")
            .or_else(|| def.get("id"))
            .and_then(Value::as_str)
            .unwrap_or("VS Code Icon Theme");
        let Some(rel_path) = def.get("path").and_then(Value::as_str) else {
            continue;
        };
        let Some(clean_rel) = sanitize_rel_path(Path::new(rel_path)) else {
            continue;
        };
        let theme_file = ext_root.join(clean_rel);
        if !theme_file.is_file() {
            continue;
        }
        let base_dir = theme_file
            .parent()
            .unwrap_or(&ext_root)
            .display()
            .to_string();
        out.push(InstalledIconTheme {
            id: format!("{ext_id}::icon::{label}"),
            name: label.to_owned(),
            is_light: label.to_ascii_lowercase().contains("light"),
            theme_file: theme_file.display().to_string(),
            base_dir,
            source: ExtensionSource::OpenVsx,
        });
    }
    out
}

fn resolve_icon_asset(base: &Path, raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim().trim_start_matches("./");
    if trimmed.is_empty() || trimmed.contains('\0') || Path::new(trimmed).is_absolute() {
        return None;
    }
    let joined = base.join(trimmed);
    let canonical = joined.canonicalize().ok()?;
    let base_canon = base.canonicalize().ok()?;
    // Allow sibling `../icons/` inside the same extension folder while never
    // allowing traversal up into the shared `extensions/` root directory.
    let ext_root_canon = extensions_root().canonicalize().ok();
    let parent_ok = canonical.starts_with(&base_canon)
        || base_canon
            .parent()
            .is_some_and(|p| ext_root_canon.as_deref() != Some(p) && canonical.starts_with(p));
    if parent_ok && canonical.is_file() {
        Some(canonical)
    } else {
        None
    }
}

fn load_icon_theme_from_disk(spec: &InstalledIconTheme) -> Result<LoadedIconTheme, String> {
    let raw = fs::read_to_string(&spec.theme_file)
        .map_err(|e| format!("Could not read icon theme {}: {e}", spec.theme_file))?;
    let cleaned = strip_jsonc(&raw);
    let doc: Value =
        serde_json::from_str(&cleaned).map_err(|e| format!("Invalid icon theme JSON: {e}"))?;
    let base = Path::new(&spec.base_dir);
    match spec.source {
        ExtensionSource::Zed => Ok(parse_zed_icon_theme_doc(&doc, &spec.name, base)),
        ExtensionSource::OpenVsx => Ok(parse_vscode_icon_theme_doc(&doc, base)),
    }
}

fn parse_zed_icon_theme_doc(doc: &Value, theme_name: &str, base: &Path) -> LoadedIconTheme {
    let mut loaded = LoadedIconTheme::default();
    let Some(themes) = doc.get("themes").and_then(Value::as_array) else {
        return loaded;
    };
    let Some(theme) = themes
        .iter()
        .find(|t| t.get("name").and_then(Value::as_str) == Some(theme_name))
        .or_else(|| themes.first())
    else {
        return loaded;
    };

    // Map icon-id -> resolved file path on disk (checking existence once).
    let mut file_icon_paths: HashMap<String, PathBuf> = HashMap::new();
    if let Some(icons) = theme.get("file_icons").and_then(Value::as_object) {
        for (key, val) in icons {
            if let Some(p_str) = val.get("path").and_then(Value::as_str) {
                if let Some(resolved) = resolve_icon_asset(base, p_str) {
                    file_icon_paths.insert(key.clone(), resolved);
                }
            }
        }
    }
    loaded.default_file = file_icon_paths
        .get("default")
        .or_else(|| file_icon_paths.get("file"))
        .cloned();
    for (lang_key, path) in &file_icon_paths {
        loaded
            .language_icons
            .insert(lang_key.to_ascii_lowercase(), path.clone());
    }

    if let Some(dir_icons) = theme.get("directory_icons").and_then(Value::as_object) {
        if let Some(p) = dir_icons
            .get("collapsed")
            .and_then(Value::as_str)
            .and_then(|s| resolve_icon_asset(base, s))
        {
            loaded.folder_collapsed = Some(p);
        }
        if let Some(p) = dir_icons
            .get("expanded")
            .and_then(Value::as_str)
            .and_then(|s| resolve_icon_asset(base, s))
        {
            loaded.folder_expanded = Some(p);
        }
    }

    if let Some(named) = theme
        .get("named_directory_icons")
        .and_then(Value::as_object)
    {
        for (folder_name, val) in named {
            let lower = folder_name.to_ascii_lowercase();
            if let Some(p) = val
                .get("collapsed")
                .and_then(Value::as_str)
                .and_then(|s| resolve_icon_asset(base, s))
            {
                loaded.named_folders_collapsed.insert(lower.clone(), p);
            }
            if let Some(p) = val
                .get("expanded")
                .and_then(Value::as_str)
                .and_then(|s| resolve_icon_asset(base, s))
            {
                loaded.named_folders_expanded.insert(lower, p);
            }
        }
    }

    if let Some(suffixes) = theme.get("file_suffixes").and_then(Value::as_object) {
        for (suffix, icon_key) in suffixes {
            if let Some(key) = icon_key.as_str() {
                if let Some(path) = file_icon_paths.get(key) {
                    loaded.file_suffixes.insert(
                        suffix.trim_start_matches('.').to_ascii_lowercase(),
                        path.clone(),
                    );
                }
            }
        }
    }

    if let Some(stems) = theme.get("file_stems").and_then(Value::as_object) {
        for (stem, icon_key) in stems {
            if let Some(key) = icon_key.as_str() {
                if let Some(path) = file_icon_paths.get(key) {
                    loaded
                        .file_names
                        .insert(stem.to_ascii_lowercase(), path.clone());
                }
            }
        }
    }

    loaded
}

fn parse_vscode_icon_theme_doc(doc: &Value, base: &Path) -> LoadedIconTheme {
    let mut loaded = LoadedIconTheme::default();
    let mut defs: HashMap<String, PathBuf> = HashMap::new();
    if let Some(icon_defs) = doc.get("iconDefinitions").and_then(Value::as_object) {
        for (key, val) in icon_defs {
            if let Some(p_str) = val.get("iconPath").and_then(Value::as_str) {
                if let Some(resolved) = resolve_icon_asset(base, p_str) {
                    defs.insert(key.clone(), resolved);
                }
            }
        }
    }
    loaded.default_file = doc
        .get("file")
        .and_then(Value::as_str)
        .and_then(|k| defs.get(k))
        .cloned();
    loaded.folder_collapsed = doc
        .get("folder")
        .and_then(Value::as_str)
        .and_then(|k| defs.get(k))
        .cloned();
    loaded.folder_expanded = doc
        .get("folderExpanded")
        .and_then(Value::as_str)
        .and_then(|k| defs.get(k))
        .cloned();

    if let Some(map) = doc.get("fileNames").and_then(Value::as_object) {
        for (name, key) in map {
            if let Some(path) = key.as_str().and_then(|k| defs.get(k)) {
                loaded
                    .file_names
                    .insert(name.to_ascii_lowercase(), path.clone());
            }
        }
    }
    if let Some(map) = doc.get("fileExtensions").and_then(Value::as_object) {
        for (ext, key) in map {
            if let Some(path) = key.as_str().and_then(|k| defs.get(k)) {
                loaded.file_suffixes.insert(
                    ext.trim_start_matches('.').to_ascii_lowercase(),
                    path.clone(),
                );
            }
        }
    }
    if let Some(map) = doc.get("folderNames").and_then(Value::as_object) {
        for (name, key) in map {
            if let Some(path) = key.as_str().and_then(|k| defs.get(k)) {
                loaded
                    .named_folders_collapsed
                    .insert(name.to_ascii_lowercase(), path.clone());
            }
        }
    }
    if let Some(map) = doc.get("folderNamesExpanded").and_then(Value::as_object) {
        for (name, key) in map {
            if let Some(path) = key.as_str().and_then(|k| defs.get(k)) {
                loaded
                    .named_folders_expanded
                    .insert(name.to_ascii_lowercase(), path.clone());
            }
        }
    }
    if let Some(map) = doc.get("languageIds").and_then(Value::as_object) {
        for (lang, key) in map {
            if let Some(path) = key.as_str().and_then(|k| defs.get(k)) {
                loaded
                    .language_icons
                    .insert(lang.to_ascii_lowercase(), path.clone());
            }
        }
    }
    loaded
}

fn inspect_vscode_extension(ext_id: &str, dir: &Path) -> ExtensionAssets {
    let ext_root = if dir.join("extension").join("package.json").is_file() {
        dir.join("extension")
    } else {
        dir.to_path_buf()
    };
    let pkg_path = ext_root.join("package.json");
    let Ok(pkg_raw) = fs::read_to_string(&pkg_path) else {
        return ExtensionAssets::default();
    };
    let Ok(pkg) = serde_json::from_str::<Value>(&pkg_raw) else {
        return ExtensionAssets::default();
    };
    let main_entry = pkg
        .get("main")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let Some(contributes) = pkg.get("contributes") else {
        return ExtensionAssets {
            main_entry,
            ..ExtensionAssets::default()
        };
    };

    let mut themes = Vec::new();
    if let Some(theme_defs) = contributes.get("themes").and_then(Value::as_array) {
        for def in theme_defs.iter().take(16) {
            let label = def
                .get("label")
                .or_else(|| def.get("id"))
                .and_then(Value::as_str)
                .unwrap_or("VS Code Theme");
            let ui_theme = def
                .get("uiTheme")
                .and_then(Value::as_str)
                .unwrap_or("vs-dark");
            let Some(rel_path) = def.get("path").and_then(Value::as_str) else {
                continue;
            };
            let Some(clean_rel) = sanitize_rel_path(Path::new(rel_path)) else {
                continue;
            };
            let theme_file = ext_root.join(clean_rel);
            if let Ok(raw) = fs::read_to_string(&theme_file) {
                if let Some(converted) = convert_vscode_theme(ext_id, label, ui_theme, &raw) {
                    themes.push(converted);
                }
            }
        }
    }

    let icon_themes = scan_vscode_icon_themes(ext_id, dir);

    let mut associations = Vec::new();
    if let Some(langs) = contributes.get("languages").and_then(Value::as_array) {
        for lang in langs {
            let Some(lang_id) = lang.get("id").and_then(Value::as_str) else {
                continue;
            };
            if let Some(exts) = lang.get("extensions").and_then(Value::as_array) {
                for ext in exts.iter().filter_map(Value::as_str) {
                    let clean = ext.trim().trim_start_matches('.').to_ascii_lowercase();
                    if !clean.is_empty() {
                        associations.push((clean, lang_id.to_ascii_lowercase()));
                    }
                }
            }
        }
    }

    let snippet_count = contributes
        .get("snippets")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);

    ExtensionAssets {
        themes,
        icon_themes,
        file_associations: associations,
        snippet_count,
        main_entry,
    }
}

fn scan_vscode_main_entry(dir: &Path) -> Option<String> {
    let ext_root = if dir.join("extension").join("package.json").is_file() {
        dir.join("extension")
    } else {
        dir.to_path_buf()
    };
    let pkg_raw = fs::read_to_string(ext_root.join("package.json")).ok()?;
    let pkg = serde_json::from_str::<Value>(&pkg_raw).ok()?;
    pkg.get("main")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Fetches the latest `Google.colab` `.vsix` metadata directly from Open VSX
/// for one-click installation from the Notebook Kernel Picker.
pub fn fetch_google_colab_item() -> Result<MarketplaceItem, String> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent(EXTENSION_USER_AGENT)
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;
    let resp = client
        .get("https://open-vsx.org/api/Google/colab")
        .send()
        .map_err(|e| format!("Could not reach Open VSX: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Open VSX returned HTTP {}", resp.status()));
    }
    let raw = resp
        .text()
        .map_err(|e| format!("Failed to read Open VSX response: {e}"))?;
    let val: Value =
        serde_json::from_str(&raw).map_err(|e| format!("Invalid Open VSX response: {e}"))?;
    let version = val
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("0.9.7")
        .to_owned();
    let download_url = val
        .get("files")
        .and_then(|f| f.get("download"))
        .and_then(Value::as_str)
        .ok_or_else(|| "Open VSX response missing .vsix download URL".to_owned())?
        .to_owned();
    Ok(MarketplaceItem {
        id: "google.colab".into(),
        name: val
            .get("displayName")
            .and_then(Value::as_str)
            .unwrap_or("Google Colab")
            .to_owned(),
        version,
        description: val
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("Connect notebooks to Google Colab GPU/TPU servers.")
            .to_owned(),
        author: "Google".into(),
        source: ExtensionSource::OpenVsx,
        downloads: val
            .get("downloadCount")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        provides: vec!["runtime".into(), "notebooks".into()],
        repository: "https://github.com/googlecolab/colab-vscode".into(),
        download_url,
    })
}

/// Parses `name = "..."` and `path_suffixes = [...]` from a Zed language
/// extension's `languages/<lang>/config.toml`.
pub fn parse_zed_language_config(raw: &str) -> Vec<(String, String)> {
    let mut name = String::new();
    let mut suffixes = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("name") {
            if let Some(val) = rest.trim().strip_prefix('=') {
                name = val
                    .trim()
                    .trim_matches('"')
                    .trim_matches('\'')
                    .to_ascii_lowercase();
            }
        } else if let Some(rest) = trimmed.strip_prefix("path_suffixes") {
            if let Some(val) = rest.trim().strip_prefix('=') {
                let inner = val.trim().trim_start_matches('[').trim_end_matches(']');
                for item in inner.split(',') {
                    let clean = item
                        .trim()
                        .trim_matches('"')
                        .trim_matches('\'')
                        .trim_start_matches('.')
                        .to_ascii_lowercase();
                    if !clean.is_empty() {
                        suffixes.push(clean);
                    }
                }
            }
        }
    }
    if name.is_empty() {
        return Vec::new();
    }
    suffixes.into_iter().map(|s| (s, name.clone())).collect()
}

/// Strips `//` line comments, `/* ... */` block comments, and trailing commas
/// from JSONC files (common in VS Code themes) while preserving all UTF-8 bytes.
pub fn strip_jsonc(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut no_comments = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let mut in_str = false;
    let mut escaped = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            no_comments.push(b);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if b == b'"' {
            in_str = true;
            no_comments.push(b'"');
            i += 1;
        } else if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
        } else {
            no_comments.push(b);
            i += 1;
        }
    }

    // Remove trailing commas before `}` or `]`.
    let mut out = Vec::with_capacity(no_comments.len());
    let mut j = 0;
    in_str = false;
    escaped = false;
    while j < no_comments.len() {
        let b = no_comments[j];
        if in_str {
            out.push(b);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
            j += 1;
            continue;
        }
        if b == b'"' {
            in_str = true;
            out.push(b'"');
            j += 1;
        } else if b == b',' {
            let mut k = j + 1;
            while k < no_comments.len() && no_comments[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < no_comments.len() && (no_comments[k] == b'}' || no_comments[k] == b']') {
                j += 1;
                continue;
            }
            out.push(b',');
            j += 1;
        } else {
            out.push(b);
            j += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(&e.into_bytes()).into_owned())
}

pub fn format_downloads(count: u64) -> String {
    if count >= 1_000_000 {
        format!("{:.1}M", count as f64 / 1_000_000.0)
    } else if count >= 1_000 {
        format!("{:.1}K", count as f64 / 1_000.0)
    } else {
        count.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        parse_open_vsx_search, parse_zed_language_config, parse_zed_search, ExtensionSource,
    };

    #[test]
    fn parses_zed_and_openvsx_registries_and_language_toml() {
        let zed_json = r#"{"data":[{"id":"dracula","name":"Dracula","version":"1.1.2","description":"Theme","authors":["Ben <a@b>"],"repository":"https://github.com/dracula/zed","provides":["themes"],"download_count":278510}]}"#;
        let zed = parse_zed_search(zed_json).unwrap();
        assert_eq!(zed.len(), 1);
        assert_eq!(zed[0].source, ExtensionSource::Zed);
        assert_eq!(zed[0].author, "Ben");

        let vsx_json = r#"{"extensions":[{"namespace":"dracula-theme","name":"theme-dracula","displayName":"Dracula Official","version":"2.25.1","description":"Official Dracula","downloadCount":123456,"categories":["Themes"],"files":{"download":"https://open-vsx.org/api/dracula-theme/theme-dracula/2.25.1/file/dracula.vsix"}}]}"#;
        let vsx = parse_open_vsx_search(vsx_json).unwrap();
        assert_eq!(vsx.len(), 1);
        assert_eq!(vsx[0].source, ExtensionSource::OpenVsx);
        assert_eq!(vsx[0].id, "vsx:dracula-theme.theme-dracula");

        let toml = "name = \"WGSL\"\npath_suffixes = [\"wgsl\", \"wesl\"]\n";
        let pairs = parse_zed_language_config(toml);
        assert_eq!(
            pairs,
            vec![
                ("wgsl".to_owned(), "wgsl".to_owned()),
                ("wesl".to_owned(), "wgsl".to_owned())
            ]
        );
    }

    #[test]
    fn runtime_extensions_install_disabled_while_static_install_enabled() {
        let item = super::MarketplaceItem {
            id: "vsx:acme.demo".into(),
            name: "Demo".into(),
            version: "1.0.0".into(),
            description: "Test".into(),
            author: "acme".into(),
            source: ExtensionSource::OpenVsx,
            downloads: 10,
            provides: vec![],
            repository: String::new(),
            download_url: "https://open-vsx.org/api/acme/demo/1.0.0/file/demo.vsix".into(),
        };
        let dir = std::path::Path::new("/tmp/demo");
        let runtime_ext = super::build_installed_extension(
            &item,
            dir,
            super::ExtensionAssets {
                main_entry: Some("extension/dist/index.js".into()),
                ..Default::default()
            },
        );
        assert!(!runtime_ext.enabled);
        assert!(runtime_ext.provides.iter().any(|p| p == "runtime"));

        let static_ext =
            super::build_installed_extension(&item, dir, super::ExtensionAssets::default());
        assert!(static_ext.enabled);
        assert!(!runtime_ext.runtime_approved);
        assert!(!runtime_ext.can_activate_runtime());
    }

    #[test]
    fn legacy_registry_disables_unapproved_runtime_extensions_on_load_and_backfill() {
        let root =
            std::env::temp_dir().join(format!("velum-ext-legacy-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let backfill_dir = root.join("legacy-backfill");
        std::fs::create_dir_all(backfill_dir.join("extension")).unwrap();
        std::fs::write(
            backfill_dir.join("extension").join("package.json"),
            r#"{"name":"legacy-backfill","main":"./out/ext.js"}"#,
        )
        .unwrap();

        let existing_main_dir = root.join("legacy-main");
        std::fs::create_dir_all(&existing_main_dir).unwrap();
        let static_dir = root.join("static-theme");
        std::fs::create_dir_all(&static_dir).unwrap();

        // Simulate a pre-fix registry.json (no `runtime_approved` field):
        // 1) OpenVSX extension with `enabled: true` and `main_entry: null` (newly detected on disk)
        // 2) OpenVSX extension with `enabled: true` and `main_entry: Some(...)` (pre-consent)
        // 3) Static theme extension with `enabled: true` and no `main_entry`
        let legacy_json = serde_json::json!({
            "extensions": [
                {
                    "id": "vsx:acme.backfill",
                    "name": "A Backfill",
                    "version": "1.0.0",
                    "description": "",
                    "author": "acme",
                    "source": "open-vsx",
                    "enabled": true,
                    "provides": [],
                    "repository": "",
                    "install_dir": backfill_dir.display().to_string(),
                },
                {
                    "id": "vsx:acme.preconsent",
                    "name": "B PreConsent",
                    "version": "1.0.0",
                    "description": "",
                    "author": "acme",
                    "source": "open-vsx",
                    "enabled": true,
                    "provides": ["runtime"],
                    "repository": "",
                    "install_dir": existing_main_dir.display().to_string(),
                    "main_entry": "extension/out/index.js"
                },
                {
                    "id": "zed:theme.static",
                    "name": "C Static",
                    "version": "1.0.0",
                    "description": "",
                    "author": "zed",
                    "source": "zed",
                    "enabled": true,
                    "provides": ["themes"],
                    "repository": "",
                    "install_dir": static_dir.display().to_string(),
                }
            ]
        });
        std::fs::write(
            root.join("registry.json"),
            serde_json::to_string_pretty(&legacy_json).unwrap(),
        )
        .unwrap();

        let loaded = super::load_installed_from_root(&root).unwrap();
        assert_eq!(loaded.len(), 3);

        let backfill = loaded.iter().find(|e| e.id == "vsx:acme.backfill").unwrap();
        assert_eq!(backfill.main_entry.as_deref(), Some("./out/ext.js"));
        assert!(
            !backfill.enabled,
            "backfilled runtime extension must be disabled"
        );
        assert!(!backfill.runtime_approved);
        assert!(!backfill.can_activate_runtime());
        assert!(backfill.provides.iter().any(|p| p == "runtime"));

        let pre = loaded
            .iter()
            .find(|e| e.id == "vsx:acme.preconsent")
            .unwrap();
        assert!(
            !pre.enabled,
            "pre-consent runtime extension must be disabled"
        );
        assert!(!pre.runtime_approved);
        assert!(!pre.can_activate_runtime());

        let static_ext = loaded.iter().find(|e| e.id == "zed:theme.static").unwrap();
        assert!(static_ext.enabled, "static extensions remain enabled");

        // Enabling a runtime extension without explicit approval must fail closed.
        assert!(
            super::set_extension_enabled_in_root(&root, "vsx:acme.backfill", true, false).is_err()
        );

        // Explicit approval enables it and persists across reload.
        let approved =
            super::set_extension_enabled_in_root(&root, "vsx:acme.backfill", true, true).unwrap();
        let backfill_approved = approved
            .iter()
            .find(|e| e.id == "vsx:acme.backfill")
            .unwrap();
        assert!(backfill_approved.can_activate_runtime());

        let reloaded = super::load_installed_from_root(&root).unwrap();
        assert!(reloaded
            .iter()
            .find(|e| e.id == "vsx:acme.backfill")
            .unwrap()
            .can_activate_runtime());

        // Disabling clears approval so re-enabling requires explicit confirmation again.
        let disabled =
            super::set_extension_enabled_in_root(&root, "vsx:acme.backfill", false, false).unwrap();
        let backfill_disabled = disabled
            .iter()
            .find(|e| e.id == "vsx:acme.backfill")
            .unwrap();
        assert!(!backfill_disabled.enabled);
        assert!(!backfill_disabled.runtime_approved);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn extraction_enforces_cumulative_size_cap_and_propagates_write_errors() {
        use std::io::Write;
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut cursor);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("a.txt", opts).unwrap();
            zw.write_all(&[b'A'; 600]).unwrap();
            zw.start_file("b.txt", opts).unwrap();
            zw.write_all(&[b'B'; 600]).unwrap();
            zw.finish().unwrap();
        }
        let zip_bytes = cursor.into_inner();
        let tmp = std::env::temp_dir().join(format!(
            "velum-ext-cap-test-{}-{}",
            std::process::id(),
            "zip"
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        // Per-file limit allows 600 bytes each, but cumulative 1000-byte cap rejects total 1200 bytes.
        assert!(super::extract_zip_with_limits(&zip_bytes, &tmp, 10, 1024, 1000).is_err());
        let _ = std::fs::remove_dir_all(&tmp);

        // Write error propagation: destination path is a regular file, not a directory.
        let blocking_file =
            std::env::temp_dir().join(format!("velum-ext-write-err-{}", std::process::id()));
        std::fs::write(&blocking_file, b"not-a-dir").unwrap();
        assert!(
            super::extract_zip_with_limits(&zip_bytes, &blocking_file, 10, 1024, 4096).is_err()
        );
        let _ = std::fs::remove_file(&blocking_file);
    }
}
