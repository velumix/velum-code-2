//! Compact, always-injected durable memory (`user` profile + `memory` notes),
//! modeled after Hermes's bounded memory store with atomic batch updates.
//! Kept separate from the full Memory Vault so every turn stays lean and
//! prompt-cache friendly.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
};

pub const USER_CHAR_LIMIT: usize = 1_500;
pub const MEMORY_CHAR_LIMIT: usize = 2_500;
const ENTRY_SEP: &str = "\n§\n";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Target {
    User,
    Memory,
}

impl Target {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "user" => Ok(Self::User),
            "memory" => Ok(Self::Memory),
            other => Err(format!(
                "Invalid memory target '{other}'. Use 'user' or 'memory'."
            )),
        }
    }

    pub fn limit(self) -> usize {
        match self {
            Self::User => USER_CHAR_LIMIT,
            Self::Memory => MEMORY_CHAR_LIMIT,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Memory => "memory",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Operation {
    pub action: String,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub old_text: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Snapshot {
    pub user: Vec<String>,
    pub memory: Vec<String>,
}

impl Snapshot {
    fn entries(&self, target: Target) -> &Vec<String> {
        match target {
            Target::User => &self.user,
            Target::Memory => &self.memory,
        }
    }

    fn entries_mut(&mut self, target: Target) -> &mut Vec<String> {
        match target {
            Target::User => &mut self.user,
            Target::Memory => &mut self.memory,
        }
    }

    pub fn char_count(&self, target: Target) -> usize {
        let items = self.entries(target);
        if items.is_empty() {
            0
        } else {
            items.join(ENTRY_SEP).chars().count()
        }
    }

    pub fn prompt_block(&self) -> String {
        if self.user.is_empty() && self.memory.is_empty() {
            return String::new();
        }
        let mut out = String::from("<velum-profile-memory>\n");
        if !self.user.is_empty() {
            out.push_str(&format!(
                "## User Profile ({}/{} chars)\n",
                self.char_count(Target::User),
                USER_CHAR_LIMIT
            ));
            for entry in &self.user {
                out.push_str("- ");
                out.push_str(entry);
                out.push('\n');
            }
        }
        if !self.memory.is_empty() {
            out.push_str(&format!(
                "## Durable Notes ({}/{} chars)\n",
                self.char_count(Target::Memory),
                MEMORY_CHAR_LIMIT
            ));
            for entry in &self.memory {
                out.push_str("- ");
                out.push_str(entry);
                out.push('\n');
            }
        }
        out.push_str("</velum-profile-memory>\n\n");
        out
    }
}

pub struct ProfileMemoryState {
    path: PathBuf,
    data: Mutex<Snapshot>,
}

impl ProfileMemoryState {
    pub fn load(path: PathBuf) -> Self {
        let data = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Snapshot>(&bytes).ok())
            .unwrap_or_default();
        Self {
            path,
            data: Mutex::new(data),
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        self.data
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn prompt_block(&self) -> String {
        self.snapshot().prompt_block()
    }

    /// Apply a batch of add/patch/remove operations atomically.
    /// Budget is validated only on the FINAL resulting entry list so callers
    /// can remove/shorten stale entries and add new ones in a single call.
    pub fn apply_batch(&self, target: Target, ops: &[Operation]) -> Result<Value, String> {
        if ops.is_empty() {
            return Err("Provide at least one operation.".into());
        }
        if ops.len() > 32 {
            return Err("At most 32 operations per memory_manage batch.".into());
        }
        let mut guard = self
            .data
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut draft = guard.clone();
        let list = draft.entries_mut(target);

        for (idx, op) in ops.iter().enumerate() {
            match op.action.trim().to_ascii_lowercase().as_str() {
                "add" => {
                    let content = op
                        .content
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            format!("Operation #{idx} ('add') requires non-empty content.")
                        })?;
                    if !list.iter().any(|existing| existing == content) {
                        list.push(content.to_owned());
                    }
                }
                "remove" => {
                    let needle = op
                        .old_text
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| format!("Operation #{idx} ('remove') requires old_text."))?;
                    let matches: Vec<usize> = list
                        .iter()
                        .enumerate()
                        .filter(|(_, e)| e.contains(needle))
                        .map(|(i, _)| i)
                        .collect();
                    match matches.as_slice() {
                        [] => {
                            return Err(format!(
                                "Operation #{idx} ('remove'): no entry matched '{needle}'."
                            ));
                        }
                        [only] => {
                            list.remove(*only);
                        }
                        _ => {
                            return Err(format!(
                                "Operation #{idx} ('remove'): '{needle}' matched {} entries; provide more specific text.",
                                matches.len()
                            ));
                        }
                    }
                }
                "patch" => {
                    let needle = op
                        .old_text
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| format!("Operation #{idx} ('patch') requires old_text."))?;
                    let replacement = op
                        .content
                        .as_deref()
                        .ok_or_else(|| format!("Operation #{idx} ('patch') requires content."))?;
                    let matches: Vec<usize> = list
                        .iter()
                        .enumerate()
                        .filter(|(_, e)| e.contains(needle))
                        .map(|(i, _)| i)
                        .collect();
                    match matches.as_slice() {
                        [] => {
                            return Err(format!(
                                "Operation #{idx} ('patch'): no entry matched '{needle}'."
                            ));
                        }
                        [only] => {
                            let entry = &list[*only];
                            if entry.matches(needle).count() != 1 {
                                return Err(format!(
                                    "Operation #{idx} ('patch'): old_text must occur once in the matched entry."
                                ));
                            }
                            let updated = entry.replacen(needle, replacement, 1).trim().to_owned();
                            if updated.is_empty() {
                                list.remove(*only);
                            } else {
                                list[*only] = updated;
                            }
                        }
                        _ => {
                            return Err(format!(
                                "Operation #{idx} ('patch'): '{needle}' matched {} entries; provide more specific text.",
                                matches.len()
                            ));
                        }
                    }
                }
                other => {
                    return Err(format!(
                        "Operation #{idx}: unknown action '{other}'. Use 'add', 'patch', or 'remove'."
                    ));
                }
            }
        }

        let used = draft.char_count(target);
        let limit = target.limit();
        if used > limit {
            return Err(format!(
                "{} memory would be {used}/{limit} chars (over budget by {}). Current entries: {}",
                target.label(),
                used - limit,
                serde_json::to_string(guard.entries(target)).unwrap_or_default()
            ));
        }

        save_file(&self.path, &draft)?;
        *guard = draft;
        Ok(json!({
            "target": target.label(),
            "used_chars": used,
            "limit_chars": limit,
            "entry_count": guard.entries(target).len(),
            "entries": guard.entries(target),
        }))
    }
}

fn save_file(path: &Path, snapshot: &Snapshot) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    crate::storage::write_json(path, snapshot)
}

pub fn setup(app: &crate::AppHandle) {
    let root = crate::paths::config_dir_override()
        .unwrap_or_else(|| app.path().app_config_dir().expect("app config directory"));
    app.manage(ProfileMemoryState::load(root.join("profile-memory.json")));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_batch_checks_final_budget_and_rolls_back_on_error() {
        let dir = std::env::temp_dir().join(format!("velum-profmem-{}", uuid::Uuid::new_v4()));
        let store = ProfileMemoryState::load(dir.join("profile-memory.json"));

        // Fill near user budget (1500 chars)
        let big = "a".repeat(1200);
        let res = store
            .apply_batch(
                Target::User,
                &[Operation {
                    action: "add".into(),
                    content: Some(big.clone()),
                    old_text: None,
                }],
            )
            .unwrap();
        assert_eq!(res["used_chars"], 1200);

        // Overflowing add fails without mutating state
        let overflow = store.apply_batch(
            Target::User,
            &[Operation {
                action: "add".into(),
                content: Some("b".repeat(400)),
                old_text: None,
            }],
        );
        assert!(overflow.is_err());
        assert_eq!(store.snapshot().user.len(), 1);

        // Remove + add in ONE atomic batch succeeds even though add alone would overflow
        let swapped = store
            .apply_batch(
                Target::User,
                &[
                    Operation {
                        action: "remove".into(),
                        content: None,
                        old_text: Some("aaaa".into()),
                    },
                    Operation {
                        action: "add".into(),
                        content: Some("User prefers concise GPUI Rust solutions.".into()),
                        old_text: None,
                    },
                ],
            )
            .unwrap();
        assert_eq!(swapped["entry_count"], 1);
        assert!(store.prompt_block().contains("GPUI Rust solutions"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
