//! Local command plugins. Only metadata is loaded at startup; JavaScript runs in
//! an opaque-origin browser worker and reaches native code through this allowlist.
use crate::plugin_github::{self, Origin};
use crate::State;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::Mutex,
};

const MAX_PLUGINS: usize = 32;
const PERMISSIONS: &[&str] = &["workspace.read", "conversation.read", "storage"];

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Command {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Manifest {
    pub api_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub author: String,
    pub entry: String,
    pub permissions: Vec<String>,
    pub commands: Vec<Command>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Installed {
    pub manifest: Manifest,
    pub digest: String,
    pub enabled: bool,
    #[serde(default)]
    pub origin: Option<Origin>,
}

#[derive(Clone, Serialize)]
pub struct Preview {
    pub manifest: Manifest,
    pub digest: String,
    pub bytes: usize,
    pub origin: Origin,
}

pub struct PluginState {
    root: PathBuf,
    installed: Mutex<HashMap<String, Installed>>,
    previews: Mutex<HashMap<String, (Preview, String)>>,
}

fn valid_id(id: &str) -> bool {
    (3..=64).contains(&id.len())
        && id.as_bytes()[0].is_ascii_lowercase()
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.')
        && !id.contains("..")
        && !id.ends_with('.')
        && ![
            "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7",
            "com8", "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
        ]
        .contains(&id.split('.').next().unwrap_or(""))
}

pub(crate) fn validate(m: &Manifest) -> Result<(), String> {
    if m.api_version != 1 {
        return Err("This plugin needs a different SDK version. Supported API: 1.".into());
    }
    if !valid_id(&m.id) || m.entry != "index.js" {
        return Err("Use a valid plugin ID and a bundled index.js entry.".into());
    }
    for (value, limit) in [
        (&m.name, 80),
        (&m.version, 40),
        (&m.description, 500),
        (&m.author, 120),
    ] {
        if value.trim().is_empty() || value.len() > limit || value.chars().any(char::is_control) {
            return Err(
                "Plugin details are empty, too long, or contain control characters.".into(),
            );
        }
    }
    if m.permissions.len() > PERMISSIONS.len()
        || m.permissions
            .iter()
            .any(|p| !PERMISSIONS.contains(&p.as_str()))
    {
        return Err("This plugin requests an unsupported permission.".into());
    }
    if m.commands.is_empty() || m.commands.len() > 20 {
        return Err("Plugins must declare between 1 and 20 commands.".into());
    }
    let mut ids = std::collections::HashSet::new();
    for command in &m.commands {
        if !valid_id(&command.id)
            || !ids.insert(&command.id)
            || command.title.trim().is_empty()
            || command.title.len() > 100
            || command.description.len() > 500
        {
            return Err("Invalid or duplicate plugin command.".into());
        }
    }
    Ok(())
}

fn read_bounded(path: &Path, limit: usize) -> Result<String, String> {
    let file = fs::File::open(path).map_err(|e| format!("Cannot open {}: {e}", path.display()))?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("Expected a regular file.".into());
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > limit {
        return Err(format!("File exceeds the {limit} byte limit."));
    }
    String::from_utf8(bytes).map_err(|_| "Only UTF-8 text files are supported.".into())
}

fn digest(manifest: &Manifest, source: &str) -> String {
    let mut hash = Sha256::new();
    // Manifest is plain data; a serialization failure would only weaken the
    // digest, never panic the caller.
    if let Ok(bytes) = serde_json::to_vec(manifest) {
        hash.update(bytes);
    }
    hash.update(source.as_bytes());
    format!("{:x}", hash.finalize())
}

pub(crate) fn package(repository: &str, commit: Option<&str>) -> Result<(Preview, String), String> {
    let (origin, text, source) = plugin_github::package(repository, commit)?;
    let manifest: Manifest =
        serde_json::from_str(&text).map_err(|e| format!("Invalid velum-plugin.json: {e}"))?;
    validate(&manifest)?;
    let digest = digest(&manifest, &source);
    Ok((
        Preview {
            manifest,
            digest,
            bytes: source.len(),
            origin,
        },
        source,
    ))
}

impl PluginState {
    pub(crate) fn preview_sync(
        &self,
        repository: &str,
        commit: Option<&str>,
    ) -> Result<Preview, String> {
        let (preview, source) = package(repository, commit)?;
        let mut previews = self
            .previews
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        previews.clear();
        previews.insert(preview.digest.clone(), (preview.clone(), source));
        Ok(preview)
    }

    pub(crate) fn install(&self, repository: &str, reviewed_digest: &str) -> Result<(), String> {
        let (preview, source) = self
            .previews
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(reviewed_digest)
            .cloned()
            .ok_or("Review this plugin again before installing.")?;
        if preview.origin.repository != plugin_github::repository(repository)? {
            return Err("Repository changed after review. Review it again.".into());
        }
        let mut installed = self
            .installed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let old = installed.get(&preview.manifest.id);
        if old
            .and_then(|p| p.origin.as_ref())
            .is_some_and(|o| o.repository != preview.origin.repository)
        {
            return Err("Another repository already uses this plugin ID. Remove the existing plugin before switching publishers.".into());
        }
        let enabled = old.map(|p| p.enabled).unwrap_or(true);
        if installed.len() >= MAX_PLUGINS && !installed.contains_key(&preview.manifest.id) {
            return Err("The 32 plugin limit has been reached.".into());
        }
        fs::create_dir_all(&self.root).map_err(|e| e.to_string())?;
        let plugin = Installed {
            manifest: preview.manifest,
            digest: preview.digest,
            enabled,
            origin: Some(preview.origin),
        };
        // Content-addressed source ensures the reviewed manifest and code stay paired.
        crate::storage::write_bytes(
            &self.root.join(format!("{}.js", plugin.digest)),
            source.as_bytes(),
        )?;
        crate::storage::write_json(
            &self.root.join(format!("{}.json", plugin.manifest.id)),
            &plugin,
        )?;
        let old = installed.insert(plugin.manifest.id.clone(), plugin.clone());
        if let Some(old) = old.filter(|old| old.digest != plugin.digest) {
            let _ = fs::remove_file(self.root.join(format!("{}.js", old.digest)));
        }
        self.previews
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(reviewed_digest);
        Ok(())
    }

    fn load(root: PathBuf) -> Self {
        let mut installed = HashMap::new();
        if let Ok(files) = fs::read_dir(&root) {
            for file in files.flatten().take(MAX_PLUGINS * 4) {
                if file.path().extension().and_then(|s| s.to_str()) != Some("json") {
                    continue;
                }
                let Ok(text) = read_bounded(&file.path(), 32 * 1024) else {
                    continue;
                };
                let Ok(mut plugin) = serde_json::from_str::<Installed>(&text) else {
                    continue;
                };
                if validate(&plugin.manifest).is_ok()
                    && file.file_name().to_string_lossy() == format!("{}.json", plugin.manifest.id)
                    && installed.len() < MAX_PLUGINS
                {
                    if plugin
                        .origin
                        .as_ref()
                        .is_none_or(|o| !plugin_github::valid_origin(o))
                    {
                        plugin.enabled = false;
                    }
                    installed.insert(plugin.manifest.id.clone(), plugin);
                }
            }
        }
        Self {
            root,
            installed: Mutex::new(installed),
            previews: Mutex::new(HashMap::new()),
        }
    }
}

pub fn setup(app: &crate::AppHandle) {
    let root = crate::paths::config_dir_override()
        .unwrap_or_else(|| app.path().app_config_dir().expect("app config directory"))
        .join("plugins");
    app.manage(PluginState::load(root));
}

pub fn plugins_list(state: State<PluginState>) -> Vec<Installed> {
    let mut list: Vec<_> = state
        .installed
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .values()
        .cloned()
        .collect();
    list.sort_by(|a, b| a.manifest.name.cmp(&b.manifest.name));
    list
}

pub fn plugins_enable(state: State<PluginState>, id: String, enabled: bool) -> Result<(), String> {
    let mut installed = state
        .installed
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let current = installed.get_mut(&id).ok_or("Plugin is not installed.")?;
    if enabled
        && current
            .origin
            .as_ref()
            .is_none_or(|o| !plugin_github::valid_origin(o))
    {
        return Err("Link this plugin to its GitHub repository before enabling it.".into());
    }
    let mut next = current.clone();
    next.enabled = enabled;
    crate::storage::write_json(&state.root.join(format!("{id}.json")), &next)?;
    *current = next;
    Ok(())
}

pub fn plugins_remove(state: State<PluginState>, id: String) -> Result<(), String> {
    let mut installed = state
        .installed
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let plugin = installed.get(&id).ok_or("Plugin is not installed.")?;
    fs::remove_file(state.root.join(format!("{id}.json"))).map_err(|e| e.to_string())?;
    let _ = fs::remove_file(state.root.join(format!("{}.js", plugin.digest)));
    let _ = fs::remove_file(state.root.join(format!("{id}.data")));
    installed.remove(&id);
    Ok(())
}
