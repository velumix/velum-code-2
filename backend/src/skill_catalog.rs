//! A small metadata directory. No startup I/O and no skill text is applied
//! until the user reviews and installs it.
use crate::{
    plugin_github::{self, Origin},
    skills::{self, Manifest},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs,
    io::Read,
    path::PathBuf,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub repository: String,
    pub commit: String,
    pub manifest: Manifest,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Catalog {
    pub schema_version: u32,
    pub skills: Vec<Entry>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct View {
    pub catalog: Catalog,
    pub fetched_at: u64,
    pub notice: Option<String>,
}
#[derive(Default)]
struct Cache {
    view: Option<View>,
    last_attempt: u64,
}
pub struct Store {
    path: PathBuf,
    cache: Mutex<Cache>,
}
fn validate(catalog: &Catalog) -> Result<(), String> {
    if catalog.schema_version != 1 || catalog.skills.len() > 500 {
        return Err("Unsupported skill directory format.".into());
    }
    let mut ids = HashSet::new();
    let mut repos = HashSet::new();
    for entry in &catalog.skills {
        if !plugin_github::valid_origin(&Origin {
            repository: entry.repository.clone(),
            commit: entry.commit.clone(),
        }) || !ids.insert(&entry.manifest.id)
            || !repos.insert(&entry.repository)
        {
            return Err("The directory contains invalid or duplicate skills.".into());
        }
        skills::validate(&entry.manifest)?;
    }
    Ok(())
}
fn parse(text: &str) -> Result<Catalog, String> {
    if text.len() > 1024 * 1024 {
        return Err("Skill directory exceeds its size limit.".into());
    }
    let catalog: Catalog =
        serde_json::from_str(text).map_err(|_| "Cannot read the skill directory.".to_string())?;
    validate(&catalog)?;
    Ok(catalog)
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
impl Store {
    fn load(&self) -> View {
        let saved = (|| {
            let file = fs::File::open(&self.path).ok()?;
            let mut text = String::new();
            file.take(1024 * 1024 + 4097)
                .read_to_string(&mut text)
                .ok()?;
            if text.len() > 1024 * 1024 + 4096 {
                return None;
            }
            let mut view: View = serde_json::from_str(&text).ok()?;
            validate(&view.catalog).ok()?;
            view.notice = None;
            Some(view)
        })();
        saved.unwrap_or_else(|| View {
            catalog: parse(include_str!("../../src/assets/skill-catalog.json"))
                .expect("bundled catalog"),
            fetched_at: 0,
            notice: None,
        })
    }
    fn get(&self, refresh: bool, fetch: impl FnOnce() -> Result<String, String>) -> View {
        let mut cache = self
            .cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let current = match cache.view.clone() {
            Some(view) => view,
            None => self.load(),
        };
        cache.view = Some(current.clone());
        let time = now();
        let fresh = current.fetched_at > 0
            && time >= current.fetched_at
            && time - current.fetched_at < 3600;
        if !refresh
            && (fresh || (cache.last_attempt > 0 && time.saturating_sub(cache.last_attempt) < 30))
        {
            return current.clone();
        }
        cache.last_attempt = time;
        let view = match fetch().and_then(|text| parse(&text)) {
            Ok(catalog) => {
                let mut view = View {
                    catalog,
                    fetched_at: time,
                    notice: None,
                };
                if crate::storage::write_json(&self.path, &view).is_err() {
                    view.notice =
                        Some("Directory loaded, but its offline copy could not be saved.".into());
                }
                view
            }
            Err(_) => {
                let mut view = current.clone();
                view.notice = Some(if view.fetched_at == 0 {
                    "Could not refresh the directory. Showing the included starter list; try Refresh when connected."
                } else {
                    "Could not refresh the directory. Showing your saved list; installed skills still work."
                }
                .into());
                view
            }
        };
        cache.view = Some(view.clone());
        view
    }
    pub(crate) fn get_sync(&self, refresh: bool) -> View {
        self.get(refresh, crate::skill_github::directory)
    }
}
pub fn setup(app: &crate::AppHandle) {
    let path = crate::paths::config_dir_override()
        .unwrap_or_else(|| app.path().app_config_dir().expect("app config directory"))
        .join("skill-directory.json");
    app.manage(Store {
        path,
        cache: Mutex::new(Cache::default()),
    });
}
