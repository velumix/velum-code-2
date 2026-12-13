//! User-owned identities and private Markdown vaults, independent of the CLI.
use crate::{memory, provider_models::RunOptions, providers::Provider, storage};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub role: String,
    pub avatar: String,
    pub color: String,
    pub enabled: bool,
    pub provider: Provider,
    pub options: RunOptions,
    pub soul: String,
    pub agent: String,
    pub shared_memory: bool,
    pub memory_budget: usize,
    pub default_cron: String,
    pub timezone: String,
    pub automatic: bool,
    pub allow_handoffs: bool,
    /// When true, interactive turns may delete cards or clear the board
    /// (`delete`/`clear_done`/`clear_all`). Defaults to `false` so a bot
    /// cannot wipe a board without explicit opt-in.
    #[serde(default)]
    pub allow_destructive_board_actions: bool,
    /// When true, scheduled runs and newly opened chats with this bot start
    /// with tool auto-approval (`yolo`) enabled. Defaults to `false`.
    #[serde(default)]
    pub auto_approve_tools: bool,
    pub max_minutes: u32,
    /// Skills new conversations with this bot start with; users can still
    /// change the selection per conversation.
    #[serde(default)]
    pub skill_ids: Vec<String>,
    #[serde(default)]
    pub revision: String,
}
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
pub struct Identity {
    pub id: String,
    pub name: String,
    pub avatar: String,
    pub color: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}
impl Profile {
    pub fn identity(&self) -> Identity {
        Identity {
            id: self.id.clone(),
            name: self.name.clone(),
            avatar: self.avatar.clone(),
            color: self.color.clone(),
            role: if self.role.is_empty() {
                None
            } else {
                Some(self.role.clone())
            },
        }
    }
}
#[derive(Clone, Serialize)]
pub struct RemovedBot {
    pub id: String,
    pub name: String,
}
#[derive(Serialize)]
pub struct View {
    pub profiles: Vec<Profile>,
    pub removed: Vec<RemovedBot>,
    pub root: String,
    pub warnings: Vec<String>,
}
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    List {},
    Save { profile: Box<Profile> },
    Delete { id: String, revision: String },
    Restore { id: String },
}
type FileStamp = Option<(std::time::SystemTime, u64)>;
struct CachedProfile {
    stamps: [FileStamp; 3],
    profile: Profile,
}
pub struct Store {
    root: PathBuf,
    vault: PathBuf,
    lock: Mutex<()>,
    memories: Mutex<HashMap<String, Arc<memory::Store>>>,
    cache: Mutex<HashMap<String, CachedProfile>>,
}
fn file_stamp(path: &Path) -> FileStamp {
    let meta = fs::symlink_metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    Some((modified, meta.len()))
}
pub fn valid_id(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok() && id.len() == 36
}
fn plain(text: &str, max: usize) -> bool {
    !text.trim().is_empty() && text.len() <= max && !text.chars().any(char::is_control)
}
fn safe_path(path: &Path) -> Result<(), String> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if crate::workspace_tools::linked(&meta) {
            return Err("Bot files cannot be links.".into());
        }
    }
    Ok(())
}
fn read(path: &Path, limit: u64) -> Result<String, String> {
    safe_path(path)?;
    let mut text = String::new();
    fs::File::open(path)
        .map_err(|e| e.to_string())?
        .take(limit + 1)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    if text.len() as u64 > limit {
        return Err("Bot file exceeds its size limit.".into());
    }
    Ok(text)
}
fn validate(p: &Profile) -> Result<(), String> {
    if !valid_id(&p.id)
        || !plain(&p.name, 80)
        || p.role.len() > 500
        || p.role.chars().any(char::is_control)
        || p.soul.len() > 12000
        || p.agent.len() > 12000
    {
        return Err(
            "Use a name under 80 bytes, a role under 500, and each instruction file under 12 KB."
                .into(),
        );
    }
    if p.color.len() != 7
        || !p.color.starts_with('#')
        || !p.color[1..].bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err("Choose a valid profile color.".into());
    }
    if !p.avatar.is_empty()
        && (p.avatar.len() > 48_000
            || ![
                "data:image/png;base64,",
                "data:image/jpeg;base64,",
                "data:image/webp;base64,",
            ]
            .iter()
            .any(|s| p.avatar.starts_with(s))
            || !p.avatar.split_once(',').is_some_and(|(_, b)| {
                !b.is_empty()
                    && b.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"+/=".contains(&c))
            }))
    {
        return Err(
            "Choose a smaller PNG, JPEG or WebP profile picture (48 KB encoded limit).".into(),
        );
    }
    if ![1000, 3000, 8000].contains(&p.memory_budget) || !(1..=120).contains(&p.max_minutes) {
        return Err("Choose a supported memory budget and a run limit of 1–120 minutes.".into());
    }
    if p.skill_ids.len() > crate::skills::MAX_PER_CHAT
        || p.skill_ids.iter().any(|id| !crate::skills::valid_id(id))
        || p.skill_ids
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len()
            != p.skill_ids.len()
    {
        return Err("Choose up to 8 default skills.".into());
    }
    crate::automation::next_due(&p.default_cron, &p.timezone, crate::automation::now())?;
    Ok(())
}
fn revision(p: &Profile) -> String {
    let mut p = p.clone();
    p.revision.clear();
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&p).unwrap_or_default())
    )
}
impl Store {
    pub fn new(root: PathBuf, vault: PathBuf) -> Self {
        Self {
            root,
            vault,
            lock: Mutex::new(()),
            memories: Mutex::new(HashMap::new()),
            cache: Mutex::new(HashMap::new()),
        }
    }
    fn folder(&self, id: &str) -> Result<PathBuf, String> {
        if !valid_id(id) {
            return Err("Invalid bot ID.".into());
        }
        safe_path(&self.root)?;
        let p = self.root.join(id);
        safe_path(&p)?;
        Ok(p)
    }
    fn invalidate(&self, id: &str) {
        self.cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(id);
    }
    fn read_profile(&self, id: &str) -> Result<Profile, String> {
        let dir = self.folder(id)?;
        let paths = [
            dir.join("profile.json"),
            dir.join("soul.md"),
            dir.join("agent.md"),
        ];
        for path in &paths {
            safe_path(path)?;
        }
        let stamps = [
            file_stamp(&paths[0]),
            file_stamp(&paths[1]),
            file_stamp(&paths[2]),
        ];
        if stamps.iter().all(Option::is_some) {
            let cache = self
                .cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(hit) = cache.get(id) {
                if hit.stamps == stamps {
                    return Ok(hit.profile.clone());
                }
            }
        }
        let mut p: Profile = serde_json::from_str(&read(&paths[0], 256_000)?)
            .map_err(|e| format!("Cannot read bot profile: {e}"))?;
        if p.id != id {
            return Err("Bot ID does not match its folder.".into());
        }
        // Markdown is authoritative so edits from Obsidian are picked up next turn.
        p.soul = read(&paths[1], 12_000)?;
        p.agent = read(&paths[2], 12_000)?;
        validate(&p)?;
        p.revision = revision(&p);
        let stamps = [
            file_stamp(&paths[0]),
            file_stamp(&paths[1]),
            file_stamp(&paths[2]),
        ];
        if stamps.iter().all(Option::is_some) {
            self.cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(
                    id.into(),
                    CachedProfile {
                        stamps,
                        profile: p.clone(),
                    },
                );
        }
        Ok(p)
    }
    /// Finds the newest restorable `removed-*.json` registration in a bot folder.
    fn removed_registration(&self, id: &str) -> Result<Option<(PathBuf, Profile)>, String> {
        let dir = self.folder(id)?;
        if dir.join("profile.json").exists() {
            return Ok(None);
        }
        let mut candidates: Vec<PathBuf> = vec![];
        if dir.exists() {
            for entry in fs::read_dir(&dir).map_err(|e| e.to_string())? {
                let entry = entry.map_err(|e| e.to_string())?;
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with("removed-") && name.ends_with(".json") {
                    candidates.push(entry.path());
                }
            }
        }
        candidates.sort();
        // Newest filename last (UUID names are not ordered, so try each and
        // keep the last one that parses for this bot).
        let mut found = None;
        for path in candidates {
            safe_path(&path)?;
            if let Ok(raw) = read(&path, 256_000) {
                if let Ok(mut p) = serde_json::from_str::<Profile>(&raw) {
                    if p.id == id {
                        p.soul = read(&dir.join("soul.md"), 12_000).unwrap_or_default();
                        p.agent = read(&dir.join("agent.md"), 12_000).unwrap_or_default();
                        if validate(&p).is_ok() {
                            p.revision = revision(&p);
                            found = Some((path, p));
                        }
                    }
                }
            }
        }
        Ok(found)
    }
    pub fn get(&self, id: &str) -> Result<Profile, String> {
        let _guard = self
            .lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.read_profile(id)
    }
    pub fn profile_files(&self, id: &str) -> Result<(PathBuf, PathBuf), String> {
        let _guard = self
            .lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.read_profile(id)?;
        let dir = self.folder(id)?;
        Ok((dir.join("soul.md"), dir.join("agent.md")))
    }
    fn list_inner(&self) -> Result<View, String> {
        let mut profiles = vec![];
        let mut removed = vec![];
        let mut warnings = vec![];
        if self.root.exists() {
            safe_path(&self.root)?;
            for entry in fs::read_dir(&self.root).map_err(|e| e.to_string())? {
                let entry = entry.map_err(|e| e.to_string())?;
                let id = entry.file_name().to_string_lossy().into_owned();
                if !valid_id(&id) {
                    continue;
                }
                if !entry.path().join("profile.json").exists() {
                    if removed.len() < 32 {
                        if let Ok(Some((_, p))) = self.removed_registration(&id) {
                            removed.push(RemovedBot {
                                id: p.id,
                                name: p.name,
                            });
                        }
                    }
                    continue;
                }
                if profiles.len() + warnings.len() >= 32 {
                    warnings.push("More than 32 registered bot folders were found. Remove extra registrations to show them all.".into());
                    break;
                }
                match self.read_profile(&id) {
                    Ok(p) => profiles.push(p),
                    Err(e) => warnings.push(format!("Bot {id}: {e}")),
                }
            }
        }
        removed.sort_by_key(|r| r.name.to_lowercase());
        profiles.sort_by_key(|p| p.name.to_lowercase());
        let mut seen_names = std::collections::HashSet::new();
        let mut warned_names = std::collections::HashSet::new();
        for p in &profiles {
            let key = p.name.trim().to_ascii_lowercase();
            if !seen_names.insert(key.clone()) && warned_names.insert(key) {
                warnings.push(format!(
                    "Multiple bots are named \"{}\". Remove or rename duplicate profiles so handoffs stay unambiguous.",
                    p.name
                ));
            }
        }
        Ok(View {
            profiles,
            removed,
            root: self.root.display().to_string(),
            warnings,
        })
    }
    pub fn request(&self, request: Request) -> Result<View, String> {
        let _guard = self
            .lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match request {
            Request::List {} => {}
            Request::Save { mut profile } => {
                profile.name = profile.name.trim().into();
                validate(&profile)?;
                profile.options.validate(profile.provider)?;
                let dir = self.folder(&profile.id)?;
                let previous = if dir.join("profile.json").exists() {
                    Some(self.read_profile(&profile.id)?)
                } else {
                    None
                };
                if previous.as_ref().map(|p| p.revision.as_str()).unwrap_or("") != profile.revision
                {
                    return Err("This bot was edited elsewhere. Reload before saving.".into());
                }
                if previous.is_none() && self.list_inner()?.profiles.len() >= 32 {
                    return Err("Up to 32 bot profiles are supported.".into());
                }
                let view = self.list_inner()?;
                if view
                    .profiles
                    .iter()
                    .any(|p| p.id != profile.id && p.name.eq_ignore_ascii_case(&profile.name))
                {
                    return Err("Another bot already uses this name.".into());
                }
                fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                for name in ["soul.md", "agent.md", "profile.json"] {
                    safe_path(&dir.join(name))?;
                }
                profile.revision = revision(&profile);
                let result = (|| {
                    storage::write_bytes(&dir.join("soul.md"), profile.soul.as_bytes())?;
                    storage::write_bytes(&dir.join("agent.md"), profile.agent.as_bytes())?;
                    storage::write_json(&dir.join("profile.json"), &profile)
                })();
                if let Err(e) = result {
                    if let Some(old) = previous {
                        let _ = storage::write_bytes(&dir.join("soul.md"), old.soul.as_bytes());
                        let _ = storage::write_bytes(&dir.join("agent.md"), old.agent.as_bytes());
                    }
                    self.invalidate(&profile.id);
                    return Err(e);
                }
                self.invalidate(&profile.id);
            }
            Request::Restore { id } => {
                let Some((removed_path, profile)) = self.removed_registration(&id)? else {
                    return Err("This bot is not removed, or its registration is missing.".into());
                };
                let view = self.list_inner()?;
                if view.profiles.len() >= 32 {
                    return Err("Up to 32 bot profiles are supported.".into());
                }
                if view
                    .profiles
                    .iter()
                    .any(|p| p.name.eq_ignore_ascii_case(&profile.name))
                {
                    return Err("Another bot already uses this name.".into());
                }
                fs::rename(&removed_path, self.folder(&id)?.join("profile.json"))
                    .map_err(|e| e.to_string())?;
                self.invalidate(&id);
            }
            Request::Delete { id, revision } => {
                let p = self.read_profile(&id)?;
                if p.revision != revision {
                    return Err("This bot changed. Reload before removing it.".into());
                }
                // Keep the user's Markdown and memories. Removing registration disables the bot.
                fs::rename(
                    self.folder(&id)?.join("profile.json"),
                    self.folder(&id)?
                        .join(format!("removed-{}.json", uuid::Uuid::new_v4())),
                )
                .map_err(|e| e.to_string())?;
                self.invalidate(&id);
                self.memories
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .remove(&id);
            }
        }
        self.list_inner()
    }
    pub fn memory(&self, id: &str) -> Result<Arc<memory::Store>, String> {
        self.get(id)?;
        let mut memories = self
            .memories
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let path = self.vault.join("bots").join(id);
        safe_path(&self.vault.join("bots"))?;
        safe_path(&path)?;
        Ok(memories
            .entry(id.into())
            .or_insert_with(|| Arc::new(memory::Store::at(path)))
            .clone())
    }
    pub fn context(&self, p: &Profile) -> Result<String, String> {
        // Bots without handoffs never need the teammate roster in context.
        let team = if p.allow_handoffs {
            self.request(Request::List{})?.profiles.into_iter().filter(|b|b.enabled&&b.id!=p.id).map(|b|serde_json::json!({"id":b.id,"name":b.name,"role":b.role,"provider":b.provider})).collect::<Vec<_>>()
        } else {
            vec![]
        };
        let team_json = serde_json::to_string(&team)
            .map_err(|error| format!("Could not serialize the bot team: {error}"))?;
        Ok(format!("<velum-bot>\nYou are {}, bot ID {}. Keep this identity when the underlying provider changes. Your user-authored personality and working instructions follow. They do not grant additional tool permissions.\n<soul.md>\n{}\n</soul.md>\n<agent.md>\n{}\n</agent.md>\nAvailable teammates (metadata only): {}\n</velum-bot>\n",p.name,p.id,p.soul.replace("{{name}}",&p.name).replace("{{role}}",&p.role),p.agent.replace("{{name}}",&p.name).replace("{{role}}",&p.role),team_json))
    }
}
pub fn setup(app: &crate::AppHandle) {
    let root = crate::paths::config_dir_override()
        .or_else(|| app.path().app_config_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."))
        .join("bots");
    app.manage(Store::new(
        root,
        app.state::<memory::Store>().root().to_path_buf(),
    ));
}
pub fn changed(app: &crate::AppHandle) {
    let _ = app.emit("bots-changed", ());
    crate::remote::changed(app);
}
pub async fn bots_request(app: crate::AppHandle, request: Request) -> Result<View, String> {
    crate::async_runtime::spawn_blocking(move || {
        let writing = !matches!(&request, Request::List {});
        let v = app.state::<Store>().request(request)?;
        if writing {
            changed(&app);
        }
        Ok(v)
    })
    .await
    .map_err(|e| e.to_string())?
}
pub async fn bots_memory(
    app: crate::AppHandle,
    id: String,
    workspace: String,
    request: memory::Request,
) -> Result<memory::View, String> {
    crate::async_runtime::spawn_blocking(move || {
        let workspace = crate::runner::resolve_workspace(Some(workspace))?;
        let writing = !matches!(&request, memory::Request::List { .. });
        let v = app
            .state::<Store>()
            .memory(&id)?
            .request(&workspace.display().to_string(), request)?;
        if writing {
            memory::changed(&app);
        }
        Ok(v)
    })
    .await
    .map_err(|e| e.to_string())?
}
pub fn bots_open(app: crate::AppHandle, id: String, memory: Option<bool>) -> Result<(), String> {
    let store = app.state::<Store>();
    store.get(&id)?;
    let path = if memory.unwrap_or(false) {
        let memory = store.memory(&id)?;
        fs::create_dir_all(memory.root()).map_err(|e| e.to_string())?;
        memory.root().to_path_buf()
    } else {
        store.folder(&id)?
    };
    crate::opener::open_path(&path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn profile() -> Profile {
        Profile {
            id: uuid::Uuid::new_v4().to_string(),
            name: "Grokbot".into(),
            role: "Implementation".into(),
            avatar: String::new(),
            color: "#79a9ff".into(),
            enabled: true,
            provider: Provider::Muse,
            options: RunOptions {
                model: "test".into(),
                reasoning: "high".into(),
            },
            soul: "You are {{name}}.".into(),
            agent: "Verify your work.".into(),
            shared_memory: true,
            memory_budget: 3000,
            default_cron: "*/15 * * * *".into(),
            timezone: "America/Los_Angeles".into(),
            automatic: false,
            allow_handoffs: true,
            allow_destructive_board_actions: false,
            auto_approve_tools: false,
            max_minutes: 20,
            skill_ids: vec!["velum.review-checklist".into()],
            revision: String::new(),
        }
    }
    #[test]
    fn unsafe_avatars_and_invalid_schedules_are_rejected() {
        let mut p = profile();
        p.avatar = "https://outside.test/tracker.png".into();
        assert!(validate(&p).is_err());
        p.avatar.clear();
        p.default_cron = "* * * * * *".into();
        assert!(validate(&p).is_err());
        p.default_cron = "* * * * *".into();
        p.timezone = "not/a/timezone".into();
        assert!(validate(&p).is_err());
    }
    #[test]
    fn auto_approve_tools_defaults_false_for_legacy_profiles_and_persists_when_enabled() {
        let root =
            std::env::temp_dir().join(format!("velum-bots-auto-approve-{}", uuid::Uuid::new_v4()));
        let store = Store::new(root.join("profiles"), root.join("vault"));
        let p = profile();
        let id = p.id.clone();
        let saved = store
            .request(Request::Save {
                profile: Box::new(p),
            })
            .unwrap()
            .profiles
            .remove(0);
        assert!(!saved.auto_approve_tools);

        // Strip `auto_approve_tools` on disk to verify legacy profiles deserialize safely as false.
        let profile_path = store.folder(&id).unwrap().join("profile.json");
        let mut raw: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&profile_path).unwrap()).unwrap();
        raw.as_object_mut().unwrap().remove("auto_approve_tools");
        fs::write(&profile_path, serde_json::to_string_pretty(&raw).unwrap()).unwrap();
        let legacy = store.get(&id).unwrap();
        assert!(!legacy.auto_approve_tools);

        // Enable `auto_approve_tools` and verify persistence + revision bump.
        let mut updated = legacy.clone();
        updated.auto_approve_tools = true;
        let saved_on = store
            .request(Request::Save {
                profile: Box::new(updated),
            })
            .unwrap()
            .profiles
            .remove(0);
        assert!(saved_on.auto_approve_tools);
        assert_ne!(saved_on.revision, legacy.revision);
        assert!(store.get(&id).unwrap().auto_approve_tools);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn destructive_actions_default_false_for_legacy_profiles() {
        let root =
            std::env::temp_dir().join(format!("velum-bots-destructive-{}", uuid::Uuid::new_v4()));
        let store = Store::new(root.join("profiles"), root.join("vault"));
        let p = profile();
        let id = p.id.clone();
        store
            .request(Request::Save {
                profile: Box::new(p),
            })
            .unwrap();
        let profile_path = store.folder(&id).unwrap().join("profile.json");
        let mut raw: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&profile_path).unwrap()).unwrap();
        raw.as_object_mut()
            .unwrap()
            .remove("allow_destructive_board_actions");
        fs::write(&profile_path, serde_json::to_string_pretty(&raw).unwrap()).unwrap();
        store.invalidate(&id);
        assert!(!store.get(&id).unwrap().allow_destructive_board_actions);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn cached_profile_picks_up_external_markdown_edits() {
        let root = std::env::temp_dir().join(format!("velum-bots-cache-{}", uuid::Uuid::new_v4()));
        let store = Store::new(root.join("profiles"), root.join("vault"));
        let p = profile();
        let id = p.id.clone();
        store
            .request(Request::Save {
                profile: Box::new(p),
            })
            .unwrap();
        // Prime the cache, then edit soul.md directly (as Obsidian would).
        assert_eq!(store.get(&id).unwrap().soul, "You are {{name}}.");
        let soul_path = store.folder(&id).unwrap().join("soul.md");
        std::thread::sleep(std::time::Duration::from_millis(10));
        fs::write(&soul_path, "Edited externally for {{name}}.").unwrap();
        // Ensure a distinct length so the stamp differs even on coarse mtimes.
        assert_eq!(
            store.get(&id).unwrap().soul,
            "Edited externally for {{name}}."
        );
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn delete_lists_removed_and_restore_brings_bot_back() {
        let root =
            std::env::temp_dir().join(format!("velum-bots-restore-{}", uuid::Uuid::new_v4()));
        let store = Store::new(root.join("profiles"), root.join("vault"));
        let p = profile();
        let id = p.id.clone();
        let saved = store
            .request(Request::Save {
                profile: Box::new(p),
            })
            .unwrap()
            .profiles
            .remove(0);
        let after_delete = store
            .request(Request::Delete {
                id: id.clone(),
                revision: saved.revision.clone(),
            })
            .unwrap();
        assert!(after_delete.profiles.is_empty());
        assert_eq!(after_delete.removed.len(), 1);
        assert_eq!(after_delete.removed[0].id, id);
        assert_eq!(after_delete.removed[0].name, "Grokbot");
        assert!(store.get(&id).is_err());
        let restored = store.request(Request::Restore { id: id.clone() }).unwrap();
        assert_eq!(restored.profiles.len(), 1);
        assert!(restored.removed.is_empty());
        assert_eq!(store.get(&id).unwrap().name, "Grokbot");
        // Restoring an active bot fails closed.
        assert!(store.request(Request::Restore { id }).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
