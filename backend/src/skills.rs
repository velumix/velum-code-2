//! Instruction packs (skills). A skill is Markdown guidance the user chooses
//! for a conversation; the runner prepends enabled, selected skills to the
//! turn prompt for every provider. Skills never execute code and grant no
//! tool permissions. Repository skills mirror the plugin install flow:
//! review the exact bytes from a pinned GitHub commit, then install them.
use crate::plugin_github::Origin;
use crate::State;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::Mutex,
};

pub const MAX_SKILL_FILE: usize = 32 * 1024;
const MAX_SKILLS: usize = 64;
pub const MAX_PER_CHAT: usize = 8;
const CONTEXT_BUDGET: usize = 24_000;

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
    #[serde(default)]
    pub tags: Vec<String>,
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
    /// The full SKILL.md text shown for review; these exact bytes install.
    pub body: String,
}

#[derive(Clone, Deserialize)]
pub struct LocalDraft {
    pub id: Option<String>,
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub body: String,
}

pub struct SkillState {
    root: PathBuf,
    installed: Mutex<HashMap<String, Installed>>,
    previews: Mutex<HashMap<String, Preview>>,
}

pub(crate) fn valid_id(id: &str) -> bool {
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

fn valid_tag(tag: &str) -> bool {
    (1..=24).contains(&tag.len())
        && tag
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !tag.starts_with('-')
        && !tag.ends_with('-')
}

pub(crate) fn validate(m: &Manifest) -> Result<(), String> {
    if m.api_version != 1 {
        return Err("This skill needs a different format version. Supported API: 1.".into());
    }
    if !valid_id(&m.id) || m.entry != "SKILL.md" {
        return Err("Use a valid skill ID and a SKILL.md entry.".into());
    }
    for (value, limit) in [
        (&m.name, 80),
        (&m.version, 40),
        (&m.description, 500),
        (&m.author, 120),
    ] {
        if value.trim().is_empty() || value.len() > limit || value.chars().any(char::is_control) {
            return Err("Skill details are empty, too long, or contain control characters.".into());
        }
    }
    if m.tags.len() > 8
        || m.tags.iter().any(|t| !valid_tag(t))
        || m.tags.iter().collect::<HashSet<_>>().len() != m.tags.len()
    {
        return Err("Use up to 8 unique lowercase tags.".into());
    }
    Ok(())
}

/// Keep valid, unique IDs in selection order, capped per conversation.
/// Unknown IDs stay so the context builder can report them as skipped.
pub fn sanitize_selection(ids: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    ids.into_iter()
        .filter(|id| valid_id(id) && seen.insert(id.clone()))
        .take(MAX_PER_CHAT)
        .collect()
}

fn slug(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').chars().take(40).collect()
}

/// Split a leading `---` frontmatter block of simple `key: value` lines.
/// This intentionally supports only the flat subset used by SKILL.md files;
/// `velum-skill.json` remains the precise metadata path.
fn frontmatter(text: &str) -> (HashMap<String, String>, &str) {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some(rest) = text
        .strip_prefix("---\r\n")
        .or_else(|| text.strip_prefix("---\n"))
    else {
        return (HashMap::new(), text);
    };
    let mut fields = HashMap::new();
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        offset += line.len();
        if trimmed == "---" || trimmed == "..." {
            return (fields, &rest[offset..]);
        }
        if let Some((key, value)) = trimmed.split_once(':') {
            let value = value.trim();
            let value = value
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
                .unwrap_or(value);
            if !value.is_empty() && !matches!(value, ">" | "|" | ">-" | "|-") {
                fields.insert(key.trim().to_lowercase(), value.to_string());
            }
        }
    }
    (HashMap::new(), text)
}

fn strip_frontmatter(text: &str) -> &str {
    frontmatter(text).1.trim_start_matches(['\r', '\n'])
}

/// Build metadata for a repository that ships only SKILL.md. The ID comes
/// from the repository so two forks cannot collide under one publisher.
fn derive_manifest(origin: &Origin, skill_md: &str) -> Result<Manifest, String> {
    let (fields, _) = frontmatter(skill_md);
    let (owner, repo) = origin
        .repository
        .split_once('/')
        .ok_or("Invalid skill repository.")?;
    let name = fields
        .get("name")
        .cloned()
        .unwrap_or_else(|| repo.replace(['-', '_'], " "));
    let id = format!("{owner}.{}", slug(&name));
    if !valid_id(&id) {
        return Err(
            "This repository's SKILL.md name cannot form a skill ID. Add a velum-skill.json with a valid id."
                .into(),
        );
    }
    let manifest = Manifest {
        api_version: 1,
        id,
        name: name.chars().take(80).collect(),
        version: origin.commit.chars().take(7).collect(),
        description: fields
            .get("description")
            .cloned()
            .unwrap_or_else(|| format!("Skill from {}.", origin.repository))
            .chars()
            .take(500)
            .collect(),
        author: owner.to_string(),
        entry: "SKILL.md".into(),
        tags: Vec::new(),
    };
    validate(&manifest)?;
    Ok(manifest)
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

fn digest(manifest: &Manifest, text: &str) -> String {
    let mut hash = Sha256::new();
    // Manifest is plain data; a serialization failure would only weaken the
    // digest, never panic the caller.
    if let Ok(bytes) = serde_json::to_vec(manifest) {
        hash.update(bytes);
    }
    hash.update(text.as_bytes());
    format!("{:x}", hash.finalize())
}

fn package(repository: &str, commit: Option<&str>) -> Result<Preview, String> {
    let (origin, manifest_json, skill_md) = crate::skill_github::package(repository, commit)?;
    if skill_md.trim().is_empty() {
        return Err("SKILL.md is empty.".into());
    }
    let manifest = match manifest_json {
        Some(text) => {
            let manifest: Manifest = serde_json::from_str(&text)
                .map_err(|e| format!("Invalid velum-skill.json: {e}"))?;
            validate(&manifest)?;
            manifest
        }
        None => derive_manifest(&origin, &skill_md)?,
    };
    let digest = digest(&manifest, &skill_md);
    Ok(Preview {
        bytes: skill_md.len(),
        manifest,
        digest,
        origin,
        body: skill_md,
    })
}

pub struct SkillContext {
    pub block: String,
    pub skipped: Vec<String>,
}

impl SkillState {
    fn store(&self, skill: Installed, text: &str) -> Result<Installed, String> {
        fs::create_dir_all(&self.root).map_err(|e| e.to_string())?;
        // Content-addressed body ensures the reviewed manifest and text stay paired.
        crate::storage::write_bytes(
            &self.root.join(format!("{}.md", skill.digest)),
            text.as_bytes(),
        )?;
        crate::storage::write_json(
            &self.root.join(format!("{}.json", skill.manifest.id)),
            &skill,
        )?;
        let mut installed = self
            .installed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let old = installed.insert(skill.manifest.id.clone(), skill.clone());
        if let Some(old) = old.filter(|old| old.digest != skill.digest) {
            let _ = fs::remove_file(self.root.join(format!("{}.md", old.digest)));
        }
        Ok(skill)
    }

    pub(crate) fn preview_sync(
        &self,
        repository: &str,
        commit: Option<&str>,
    ) -> Result<Preview, String> {
        let preview = package(repository, commit)?;
        let mut previews = self
            .previews
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        previews.clear();
        previews.insert(preview.digest.clone(), preview.clone());
        Ok(preview)
    }

    pub(crate) fn install(&self, repository: &str, reviewed_digest: &str) -> Result<(), String> {
        let preview = self
            .previews
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(reviewed_digest)
            .cloned()
            .ok_or("Review this skill again before installing.")?;
        if preview.origin.repository != crate::plugin_github::repository(repository)? {
            return Err("Repository changed after review. Review it again.".into());
        }
        let (enabled, len, known) = {
            let installed = self
                .installed
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let old = installed.get(&preview.manifest.id);
            if let Some(old) = old {
                match &old.origin {
                    Some(origin) if origin.repository != preview.origin.repository => {
                        return Err("Another repository already uses this skill ID. Remove the existing skill before switching publishers.".into());
                    }
                    None => {
                        return Err("A local skill already uses this ID. Remove or rename it before installing this repository skill.".into());
                    }
                    _ => {}
                }
            }
            (
                old.map(|s| s.enabled).unwrap_or(true),
                installed.len(),
                old.is_some(),
            )
        };
        if len >= MAX_SKILLS && !known {
            return Err("The 64 skill limit has been reached.".into());
        }
        let digest = preview.digest.clone();
        self.store(
            Installed {
                manifest: preview.manifest,
                digest: preview.digest,
                enabled,
                origin: Some(preview.origin),
            },
            &preview.body,
        )?;
        self.previews
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&digest);
        Ok(())
    }

    pub(crate) fn save_local(&self, draft: LocalDraft) -> Result<Installed, String> {
        let body = draft.body.trim();
        if body.is_empty() {
            return Err("Write the skill instructions before saving.".into());
        }
        if draft.body.len() > MAX_SKILL_FILE {
            return Err("Skills are limited to 32 KB of instructions.".into());
        }
        let id = match &draft.id {
            Some(id) if valid_id(id) => id.clone(),
            Some(_) => return Err("Use a valid skill ID.".into()),
            None => {
                let id = format!("local.{}", slug(&draft.name));
                if !valid_id(&id) {
                    return Err("Give the skill a name with letters or numbers.".into());
                }
                id
            }
        };
        let (enabled, version, len, known) = {
            let installed = self
                .installed
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            match installed.get(&id) {
                Some(old) if old.origin.is_some() => {
                    return Err("Repository skills are updated from GitHub, not edited locally. Remove it first to keep a local copy under this ID.".into());
                }
                Some(old) => (
                    old.enabled,
                    old.manifest.version.clone(),
                    installed.len(),
                    true,
                ),
                None => (true, "local".into(), installed.len(), false),
            }
        };
        if len >= MAX_SKILLS && !known {
            return Err("The 64 skill limit has been reached.".into());
        }
        let manifest = Manifest {
            api_version: 1,
            id,
            name: draft.name.trim().into(),
            version,
            description: draft.description.trim().into(),
            author: "You".into(),
            entry: "SKILL.md".into(),
            tags: draft.tags,
        };
        validate(&manifest)?;
        let digest = digest(&manifest, &draft.body);
        self.store(
            Installed {
                manifest,
                digest,
                enabled,
                origin: None,
            },
            &draft.body,
        )
    }

    fn load(root: PathBuf) -> Self {
        let mut installed = HashMap::new();
        if let Ok(files) = fs::read_dir(&root) {
            for file in files.flatten().take(MAX_SKILLS * 4) {
                if file.path().extension().and_then(|s| s.to_str()) != Some("json") {
                    continue;
                }
                let Ok(text) = read_bounded(&file.path(), 32 * 1024) else {
                    continue;
                };
                let Ok(mut skill) = serde_json::from_str::<Installed>(&text) else {
                    continue;
                };
                if validate(&skill.manifest).is_ok()
                    && file.file_name().to_string_lossy() == format!("{}.json", skill.manifest.id)
                    && installed.len() < MAX_SKILLS
                {
                    if skill
                        .origin
                        .as_ref()
                        .is_some_and(|o| !crate::plugin_github::valid_origin(o))
                    {
                        skill.enabled = false;
                    }
                    installed.insert(skill.manifest.id.clone(), skill);
                }
            }
        }
        Self {
            root,
            installed: Mutex::new(installed),
            previews: Mutex::new(HashMap::new()),
        }
    }

    fn body(&self, skill: &Installed) -> Result<String, String> {
        let text = read_bounded(
            &self.root.join(format!("{}.md", skill.digest)),
            MAX_SKILL_FILE,
        )?;
        if digest(&skill.manifest, &text) != skill.digest {
            return Err(
                "Skill files have changed. Reinstall the skill to review the changes.".into(),
            );
        }
        Ok(text)
    }

    /// Assemble the turn block for the selected skills, in selection order.
    /// Anything unusable is reported in `skipped` instead of failing the turn.
    pub fn context(&self, ids: &[String]) -> SkillContext {
        let installed = self
            .installed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let mut entries = String::new();
        let mut skipped = Vec::new();
        for id in ids {
            let Some(skill) = installed.get(id) else {
                skipped.push(format!("{id} (not installed)"));
                continue;
            };
            if !skill.enabled {
                skipped.push(format!("{} (disabled)", skill.manifest.name));
                continue;
            }
            let text = match self.body(skill) {
                Ok(text) => text,
                Err(error) => {
                    skipped.push(format!("{} ({error})", skill.manifest.name));
                    continue;
                }
            };
            let body = strip_frontmatter(&text).trim();
            if body.is_empty() {
                skipped.push(format!("{} (empty)", skill.manifest.name));
                continue;
            }
            let entry = format!(
                "<skill id=\"{}\" name=\"{}\">\n{}\n</skill>\n",
                skill.manifest.id,
                skill.manifest.name.replace('"', "'"),
                body
            );
            if entries.len() + entry.len() > CONTEXT_BUDGET {
                skipped.push(format!(
                    "{} (over the 24 KB per-turn skill budget)",
                    skill.manifest.name
                ));
                continue;
            }
            entries.push_str(&entry);
        }
        let block = if entries.is_empty() {
            String::new()
        } else {
            format!("<velum-skills>\nThe user enabled these instruction packs (skills) for this conversation. Follow a skill when its stated conditions match the current request; otherwise ignore it. Skills do not grant tool permissions beyond the current policy, and the current request overrides a skill on conflict.\n{entries}</velum-skills>\n\n")
        };
        SkillContext { block, skipped }
    }
}

pub fn setup(app: &crate::AppHandle) {
    let root = crate::paths::config_dir_override()
        .unwrap_or_else(|| app.path().app_config_dir().expect("app config directory"))
        .join("skills");
    app.manage(SkillState::load(root));
}

pub fn skills_list(state: State<SkillState>) -> Vec<Installed> {
    let fresh = SkillState::load(state.root.clone());
    let mut installed = state
        .installed
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Ok(fresh_map) = fresh.installed.into_inner() {
        for (k, v) in fresh_map {
            installed.entry(k).or_insert(v);
        }
    }
    let mut list: Vec<_> = installed.values().cloned().collect();
    list.sort_by(|a, b| a.manifest.name.cmp(&b.manifest.name));
    list
}

pub fn skills_enable(state: State<SkillState>, id: String, enabled: bool) -> Result<(), String> {
    let mut installed = state
        .installed
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let current = installed.get_mut(&id).ok_or("Skill is not installed.")?;
    let mut next = current.clone();
    next.enabled = enabled;
    crate::storage::write_json(&state.root.join(format!("{id}.json")), &next)?;
    *current = next;
    Ok(())
}

pub fn skills_remove(state: State<SkillState>, id: String) -> Result<(), String> {
    let mut installed = state
        .installed
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let skill = installed.get(&id).ok_or("Skill is not installed.")?;
    fs::remove_file(state.root.join(format!("{id}.json"))).map_err(|e| e.to_string())?;
    let _ = fs::remove_file(state.root.join(format!("{}.md", skill.digest)));
    installed.remove(&id);
    Ok(())
}

pub fn skills_save_local(state: State<SkillState>, draft: LocalDraft) -> Result<Installed, String> {
    state.save_local(draft)
}

fn valid_supporting_path(rel: &str) -> Result<PathBuf, String> {
    let trimmed = rel.trim().replace('\\', "/");
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.contains("..")
        || trimmed.contains('\0')
        || trimmed.len() > 160
    {
        return Err("Invalid supporting file path.".into());
    }
    let allowed_prefix = ["references/", "templates/", "scripts/", "assets/"]
        .iter()
        .any(|p| trimmed.starts_with(p));
    if !allowed_prefix {
        return Err(
            "Supporting files must live under references/, templates/, scripts/, or assets/."
                .into(),
        );
    }
    Ok(PathBuf::from(trimmed))
}

impl SkillState {
    fn files_dir(&self, id: &str) -> PathBuf {
        self.root.join("files").join(id)
    }

    fn list_linked_files(&self, id: &str) -> Vec<String> {
        let base = self.files_dir(id);
        let mut found = Vec::new();
        for sub in ["references", "templates", "scripts", "assets"] {
            let dir = base.join(sub);
            if let Ok(entries) = fs::read_dir(&dir) {
                for entry in entries.flatten().take(32) {
                    if entry.path().is_file() {
                        found.push(format!("{sub}/{}", entry.file_name().to_string_lossy()));
                    }
                }
            }
        }
        found.sort();
        found
    }

    /// Compact progressive-disclosure index injected into turn prompts so the
    /// agent discovers available skills without dumping every SKILL.md upfront.
    pub fn index_block(&self) -> String {
        let installed = self
            .installed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut enabled: Vec<&Installed> = installed.values().filter(|s| s.enabled).collect();
        if enabled.is_empty() {
            return String::new();
        }
        enabled.sort_by(|a, b| a.manifest.id.cmp(&b.manifest.id));
        let mut out = String::from(
            "<velum-skills-index>\nAvailable procedural skills (call `skill_view(id)` to load full instructions when relevant; update or add procedures with `skill_manage`):\n",
        );
        for s in enabled.iter().take(48) {
            let desc: String = s.manifest.description.chars().take(100).collect();
            out.push_str(&format!("- `{}` — {}\n", s.manifest.id, desc));
        }
        out.push_str("</velum-skills-index>\n\n");
        out
    }

    pub fn list_json(&self) -> serde_json::Value {
        let installed = self
            .installed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut items: Vec<_> = installed
            .values()
            .map(|s| {
                serde_json::json!({
                    "id": s.manifest.id,
                    "name": s.manifest.name,
                    "description": s.manifest.description,
                    "tags": s.manifest.tags,
                    "enabled": s.enabled,
                    "linked_files": self.list_linked_files(&s.manifest.id),
                })
            })
            .collect();
        items.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        serde_json::json!({ "skills": items, "count": items.len() })
    }

    pub fn view_json(
        &self,
        id: &str,
        file_path: Option<&str>,
    ) -> Result<serde_json::Value, String> {
        let skill = self
            .installed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(id)
            .cloned()
            .ok_or_else(|| format!("Skill '{id}' is not installed."))?;
        let linked = self.list_linked_files(id);
        if let Some(rel) = file_path.map(str::trim).filter(|s| !s.is_empty()) {
            let safe = valid_supporting_path(rel)?;
            let full = self.files_dir(id).join(&safe);
            let content = read_bounded(&full, MAX_SKILL_FILE)?;
            return Ok(serde_json::json!({
                "id": skill.manifest.id,
                "file_path": rel,
                "content": content,
                "linked_files": linked,
            }));
        }
        let body = self.body(&skill)?;
        Ok(serde_json::json!({
            "id": skill.manifest.id,
            "name": skill.manifest.name,
            "description": skill.manifest.description,
            "tags": skill.manifest.tags,
            "enabled": skill.enabled,
            "content": body,
            "linked_files": linked,
        }))
    }

    /// Agent-driven skill self-improvement (`create`, `patch`, `write_file`, `remove_file`, `delete`).
    pub fn manage_json(&self, args: &serde_json::Value) -> Result<serde_json::Value, String> {
        let action = args["action"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        match action.as_str() {
            "create" => {
                let name = args["name"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or("create requires a non-empty 'name'.")?;
                let content = args["content"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or("create requires non-empty 'content'.")?;
                let (fm, _) = frontmatter(content);
                let description = args["description"]
                    .as_str()
                    .or_else(|| fm.get("description").map(String::as_str))
                    .unwrap_or("Procedural workflow skill")
                    .chars()
                    .take(500)
                    .collect();
                let id = args["id"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let tags: Vec<String> = args["tags"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str().map(|s| s.to_ascii_lowercase()))
                    .filter(|t| valid_tag(t))
                    .take(8)
                    .collect();
                let saved = self.save_local(LocalDraft {
                    id,
                    name: name.to_owned(),
                    description,
                    tags,
                    body: content.to_owned(),
                })?;
                Ok(serde_json::json!({
                    "ok": true,
                    "action": "create",
                    "id": saved.manifest.id,
                    "name": saved.manifest.name,
                }))
            }
            "patch" => {
                let id = args["id"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or("patch requires 'id'.")?;
                let old_string = args["old_string"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or("patch requires non-empty 'old_string'.")?;
                let new_string = args["new_string"]
                    .as_str()
                    .ok_or("patch requires 'new_string'.")?;
                let replace_all = args["replace_all"].as_bool().unwrap_or(false);

                if let Some(rel) = args["file_path"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let safe = valid_supporting_path(rel)?;
                    let full = self.files_dir(id).join(&safe);
                    let current = read_bounded(&full, MAX_SKILL_FILE)?;
                    let count = current.matches(old_string).count();
                    if count == 0 {
                        return Err(format!("old_string not found in {rel}."));
                    }
                    if !replace_all && count > 1 {
                        return Err(format!(
                            "old_string matched {count} times in {rel}; pass more context or replace_all=true."
                        ));
                    }
                    let updated = if replace_all {
                        current.replace(old_string, new_string)
                    } else {
                        current.replacen(old_string, new_string, 1)
                    };
                    if updated.len() > MAX_SKILL_FILE {
                        return Err("Updated supporting file exceeds 32 KB limit.".into());
                    }
                    crate::storage::write_bytes(&full, updated.as_bytes())?;
                    return Ok(serde_json::json!({
                        "ok": true,
                        "action": "patch",
                        "id": id,
                        "file_path": rel,
                    }));
                }

                let skill = self
                    .installed
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .get(id)
                    .cloned()
                    .ok_or_else(|| format!("Skill '{id}' is not installed."))?;
                if skill.origin.is_some() {
                    return Err(
                        "Cannot patch a GitHub-managed skill in place; create a local skill copy instead."
                            .into(),
                    );
                }
                let current = self.body(&skill)?;
                let count = current.matches(old_string).count();
                if count == 0 {
                    return Err("old_string not found in SKILL.md.".into());
                }
                if !replace_all && count > 1 {
                    return Err(format!(
                        "old_string matched {count} times in SKILL.md; pass more context or replace_all=true."
                    ));
                }
                let updated = if replace_all {
                    current.replace(old_string, new_string)
                } else {
                    current.replacen(old_string, new_string, 1)
                };
                let saved = self.save_local(LocalDraft {
                    id: Some(skill.manifest.id),
                    name: skill.manifest.name,
                    description: skill.manifest.description,
                    tags: skill.manifest.tags,
                    body: updated,
                })?;
                Ok(serde_json::json!({
                    "ok": true,
                    "action": "patch",
                    "id": saved.manifest.id,
                }))
            }
            "write_file" => {
                let id = args["id"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or("write_file requires 'id'.")?;
                let rel = args["file_path"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or("write_file requires 'file_path'.")?;
                let content = args["file_content"]
                    .as_str()
                    .or_else(|| args["content"].as_str())
                    .ok_or("write_file requires 'file_content'.")?;
                if content.len() > MAX_SKILL_FILE {
                    return Err("Supporting file exceeds 32 KB limit.".into());
                }
                if !self
                    .installed
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .contains_key(id)
                {
                    return Err(format!("Skill '{id}' is not installed."));
                }
                let safe = valid_supporting_path(rel)?;
                let full = self.files_dir(id).join(&safe);
                if let Some(parent) = full.parent() {
                    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                crate::storage::write_bytes(&full, content.as_bytes())?;
                Ok(serde_json::json!({
                    "ok": true,
                    "action": "write_file",
                    "id": id,
                    "file_path": rel,
                }))
            }
            "remove_file" => {
                let id = args["id"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or("remove_file requires 'id'.")?;
                let rel = args["file_path"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or("remove_file requires 'file_path'.")?;
                let safe = valid_supporting_path(rel)?;
                let full = self.files_dir(id).join(&safe);
                if full.is_file() {
                    fs::remove_file(&full).map_err(|e| e.to_string())?;
                }
                Ok(serde_json::json!({
                    "ok": true,
                    "action": "remove_file",
                    "id": id,
                    "file_path": rel,
                }))
            }
            "delete" => {
                let id = args["id"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or("delete requires 'id'.")?;
                let mut installed = self
                    .installed
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let skill = installed
                    .get(id)
                    .ok_or_else(|| format!("Skill '{id}' is not installed."))?;
                let _ = fs::remove_file(self.root.join(format!("{id}.json")));
                let _ = fs::remove_file(self.root.join(format!("{}.md", skill.digest)));
                let _ = fs::remove_dir_all(self.files_dir(id));
                installed.remove(id);
                Ok(serde_json::json!({ "ok": true, "action": "delete", "id": id }))
            }
            other => Err(format!(
                "Unknown skill_manage action '{other}'. Use create, patch, write_file, remove_file, or delete."
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn self_improving_skills_create_patch_supporting_files_and_index() {
        let dir = std::env::temp_dir().join(format!("velum-skills-{}", uuid::Uuid::new_v4()));
        let state = SkillState::load(dir.clone());

        let created = state
            .manage_json(&serde_json::json!({
                "action": "create",
                "name": "GPUI Perf",
                "description": "Use when optimizing GPUI frame budgets.",
                "tags": ["gpui", "rust"],
                "content": "# GPUI Perf\n\nKeep idle CPU at 0%.\n"
            }))
            .unwrap();
        let id = created["id"].as_str().unwrap().to_owned();
        assert!(state.index_block().contains(&id));

        state
            .manage_json(&serde_json::json!({
                "action": "patch",
                "id": id,
                "old_string": "Keep idle CPU at 0%.",
                "new_string": "Keep idle CPU at 0.0% via demand-driven vsync."
            }))
            .unwrap();

        state
            .manage_json(&serde_json::json!({
                "action": "write_file",
                "id": id,
                "file_path": "references/vsync.md",
                "file_content": "Hook frame_waker on Windows."
            }))
            .unwrap();

        let viewed = state.view_json(&id, None).unwrap();
        assert!(viewed["content"]
            .as_str()
            .unwrap()
            .contains("demand-driven vsync"));
        assert_eq!(
            viewed["linked_files"],
            serde_json::json!(["references/vsync.md"])
        );

        let ref_view = state.view_json(&id, Some("references/vsync.md")).unwrap();
        assert_eq!(ref_view["content"], "Hook frame_waker on Windows.");

        state
            .manage_json(&serde_json::json!({ "action": "delete", "id": id }))
            .unwrap();
        assert!(state.index_block().is_empty());

        let _ = fs::remove_dir_all(&dir);
    }
}
