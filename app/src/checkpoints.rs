//! Lightweight pre-turn workspace checkpoints for safe one-click agent rollback.
//!
//! Captured immediately before each agent turn:
//! - In a Git repository: records `HEAD`, every currently modified/untracked
//!   file's exact bytes that can be safely snapshotted, and the set of
//!   pre-existing untracked files. On rollback, dirty files restore their exact
//!   pre-turn bytes, previously clean tracked files restore from `HEAD`, and
//!   newly created agent files are removed.
//! - Outside Git: snapshots open/small workspace text files directly.
//!
//! Safety: if a pre-existing file cannot be snapshotted exactly (too large,
//! unreadable, etc.), restore refuses to overwrite or delete it.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

const MAX_CHECKPOINTS: usize = 12;
const MAX_SNAPSHOT_FILE_BYTES: u64 = 512 * 1024;
const MAX_NONGIT_FILES: usize = 400;

#[derive(Clone, Debug)]
pub struct TurnCheckpoint {
    pub id: u64,
    pub label: String,
    pub workspace: PathBuf,
    pub git_head: Option<String>,
    /// Exact pre-turn file contents (relative `/` paths) for dirty/untracked/open files.
    pub saved_files: HashMap<String, Vec<u8>>,
    /// Relative paths that existed before the turn (used to identify newly created files).
    pub pre_existing_untracked: HashSet<String>,
    /// Pre-existing paths that could not be snapshotted exactly; restore must not
    /// overwrite/delete these because doing so could lose user work.
    pub unsnapshotted_pre_existing: HashSet<String>,
    /// Files changed during this turn (populated on TurnEnd).
    pub touched_files: Vec<PathBuf>,
}

#[derive(Clone, Debug, Default)]
pub struct RestoreSummary {
    pub restored: usize,
    pub removed: usize,
    pub paths: Vec<PathBuf>,
}

pub struct CheckpointStore {
    next_id: u64,
    items: Vec<TurnCheckpoint>,
}

impl CheckpointStore {
    pub fn new() -> Self {
        Self {
            next_id: 1,
            items: Vec::new(),
        }
    }

    pub fn push(&mut self, mut cp: TurnCheckpoint) {
        cp.id = self.next_id;
        self.next_id += 1;
        self.items.push(cp);
        if self.items.len() > MAX_CHECKPOINTS {
            let excess = self.items.len() - MAX_CHECKPOINTS;
            self.items.drain(..excess);
        }
    }

    pub fn latest(&self) -> Option<&TurnCheckpoint> {
        self.items.last()
    }

    pub fn latest_mut(&mut self) -> Option<&mut TurnCheckpoint> {
        self.items.last_mut()
    }

    pub fn pop_latest(&mut self) -> Option<TurnCheckpoint> {
        self.items.pop()
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }
}

fn run_git(ws: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new("git");
    cmd.args(args).current_dir(ws);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn run_git_bytes(ws: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let mut cmd = Command::new("git");
    cmd.args(args).current_dir(ws);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(out.stdout)
}

fn rel_slash(ws: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(ws).ok()?;
    sanitize_rel_slash(&rel.to_string_lossy().replace('\\', "/"))
}

fn sanitize_rel_slash(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let rel = Path::new(raw);
    let mut clean = Vec::<String>::new();
    for comp in rel.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(part) => {
                let s = part.to_string_lossy();
                if s.is_empty() || s == "." || s == ".." || s.contains('\0') {
                    return None;
                }
                clean.push(s.into_owned());
            }
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if clean.is_empty() {
        None
    } else {
        Some(clean.join("/"))
    }
}

fn resolve_workspace_path(workspace: &Path, rel: &str) -> Result<PathBuf, String> {
    let safe_rel =
        sanitize_rel_slash(rel).ok_or_else(|| format!("Refusing unsafe checkpoint path: {rel}"))?;
    let ws_canon = workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_path_buf());
    let full = workspace.join(&safe_rel);
    let parent = full
        .parent()
        .ok_or_else(|| format!("Checkpoint path has no parent: {rel}"))?;
    if parent.exists() {
        let parent_canon = parent
            .canonicalize()
            .map_err(|e| format!("Failed to resolve checkpoint parent for {rel}: {e}"))?;
        if !parent_canon.starts_with(&ws_canon) {
            return Err(format!("Checkpoint path escapes workspace: {rel}"));
        }
    }
    if full.exists() {
        let full_canon = full
            .canonicalize()
            .map_err(|e| format!("Failed to resolve checkpoint path {rel}: {e}"))?;
        if !full_canon.starts_with(&ws_canon) {
            return Err(format!("Checkpoint path escapes workspace: {rel}"));
        }
    } else {
        // For a non-existent target, ensure its lexical location is inside workspace.
        let lexical = workspace.join(&safe_rel);
        if !lexical.starts_with(workspace) && !lexical.starts_with(&ws_canon) {
            return Err(format!("Checkpoint path escapes workspace: {rel}"));
        }
    }
    Ok(full)
}

fn read_small(path: &Path) -> Option<Vec<u8>> {
    let meta = fs::symlink_metadata(path).ok()?;
    let ft = meta.file_type();
    if ft.is_symlink() || !ft.is_file() || meta.len() > MAX_SNAPSHOT_FILE_BYTES {
        return None;
    }
    fs::read(path).ok()
}

/// Captures a pre-turn workspace checkpoint off the UI thread.
pub fn capture_checkpoint(
    workspace: &Path,
    label: String,
    open_paths: &[PathBuf],
) -> TurnCheckpoint {
    let git_head = run_git(workspace, &["rev-parse", "HEAD"])
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    let mut saved_files = HashMap::new();
    let mut pre_existing_untracked = HashSet::new();
    let mut unsnapshotted_pre_existing = HashSet::new();

    if git_head.is_some() {
        if let Some(porcelain) = run_git(workspace, &["status", "--porcelain", "-uall"]) {
            for entry in crate::diff_view::parse_porcelain_status(&porcelain) {
                let Some(rel) = sanitize_rel_slash(&entry.path) else {
                    continue;
                };
                let full = workspace.join(&rel);
                if entry.is_untracked() {
                    pre_existing_untracked.insert(rel.clone());
                }
                if let Some(bytes) = read_small(&full) {
                    saved_files.insert(rel, bytes);
                } else if full.exists() {
                    // Pre-existing file exists but cannot be snapshotted exactly.
                    // Mark it so restore refuses to overwrite/delete it.
                    unsnapshotted_pre_existing.insert(rel.clone());
                    if entry.is_untracked() {
                        pre_existing_untracked.insert(rel);
                    }
                } else if !entry.is_untracked() {
                    // Dirty tracked path that no longer exists on disk (deleted/renamed)
                    // is pre-existing; restore may need HEAD bytes and must not guess.
                    unsnapshotted_pre_existing.insert(rel);
                }
            }
        }
        // Also snapshot any open tabs in case they differ from disk or aren't tracked.
        for path in open_paths {
            if let Some(rel) = rel_slash(workspace, path) {
                if let std::collections::hash_map::Entry::Vacant(e) = saved_files.entry(rel.clone())
                {
                    if let Some(bytes) = read_small(path) {
                        e.insert(bytes);
                    } else if path.exists() {
                        unsnapshotted_pre_existing.insert(rel);
                    }
                }
            }
        }
    } else {
        // Non-git workspace: snapshot open files + small workspace source files.
        for path in open_paths {
            if let Some(rel) = rel_slash(workspace, path) {
                if let Some(bytes) = read_small(path) {
                    saved_files.insert(rel.clone(), bytes);
                    pre_existing_untracked.insert(rel);
                } else if path.exists() {
                    pre_existing_untracked.insert(rel.clone());
                    unsnapshotted_pre_existing.insert(rel);
                }
            }
        }
        for indexed in crate::explorer::index_workspace_files(workspace)
            .into_iter()
            .take(MAX_NONGIT_FILES)
        {
            if saved_files.contains_key(&indexed.rel)
                || unsnapshotted_pre_existing.contains(&indexed.rel)
            {
                continue;
            }
            if let Some(bytes) = read_small(&indexed.path) {
                saved_files.insert(indexed.rel.clone(), bytes);
                pre_existing_untracked.insert(indexed.rel);
            } else if indexed.path.exists() {
                pre_existing_untracked.insert(indexed.rel.clone());
                unsnapshotted_pre_existing.insert(indexed.rel);
            }
        }
    }

    TurnCheckpoint {
        id: 0,
        label,
        workspace: workspace.to_path_buf(),
        git_head,
        saved_files,
        pre_existing_untracked,
        unsnapshotted_pre_existing,
        touched_files: Vec::new(),
    }
}

/// Computes which files changed on disk compared to `cp` after a turn finishes.
pub fn compute_touched_files(cp: &TurnCheckpoint) -> Vec<PathBuf> {
    let mut touched = Vec::new();
    if let Some(head) = &cp.git_head {
        if let Some(porcelain) = run_git(&cp.workspace, &["status", "--porcelain", "-uall"]) {
            for entry in crate::diff_view::parse_porcelain_status(&porcelain) {
                let Some(rel) = sanitize_rel_slash(&entry.path) else {
                    continue;
                };
                let Ok(full) = resolve_workspace_path(&cp.workspace, &rel) else {
                    continue;
                };
                if let Some(pre) = cp.saved_files.get(&rel) {
                    let cur = fs::read(&full).ok();
                    if cur.as_deref() != Some(pre.as_slice()) {
                        touched.push(full);
                    }
                } else if entry.is_untracked() {
                    if !cp.pre_existing_untracked.contains(&rel) {
                        touched.push(full);
                    } else if cp.unsnapshotted_pre_existing.contains(&rel) {
                        // Existed before turn but we couldn't snapshot exact bytes.
                        // Surface it as touched so the user can decide manually.
                        touched.push(full);
                    }
                } else if cp.unsnapshotted_pre_existing.contains(&rel) {
                    // Pre-existing dirty tracked file without exact snapshot.
                    touched.push(full);
                } else {
                    // Was clean at HEAD before the turn, now modified/deleted.
                    let head_spec = format!("{head}:{rel}");
                    let cur = fs::read(&full).ok();
                    let head_bytes = run_git_bytes(&cp.workspace, &["show", &head_spec]);
                    if cur != head_bytes {
                        touched.push(full);
                    }
                }
            }
        }
    } else {
        for (rel, pre) in &cp.saved_files {
            let Ok(full) = resolve_workspace_path(&cp.workspace, rel) else {
                continue;
            };
            let cur = fs::read(&full).ok();
            if cur.as_deref() != Some(pre.as_slice()) {
                touched.push(full);
            }
        }
        for indexed in crate::explorer::index_workspace_files(&cp.workspace)
            .into_iter()
            .take(MAX_NONGIT_FILES)
        {
            let Some(rel) = sanitize_rel_slash(&indexed.rel) else {
                continue;
            };
            if !cp.pre_existing_untracked.contains(&rel)
                && !cp.unsnapshotted_pre_existing.contains(&rel)
            {
                if let Ok(full) = resolve_workspace_path(&cp.workspace, &rel) {
                    touched.push(full);
                }
            }
        }
    }
    touched.sort();
    touched.dedup();
    touched
}

/// Restores workspace files back to the exact state captured in `cp`.
pub fn restore_checkpoint(cp: &TurnCheckpoint) -> Result<RestoreSummary, String> {
    let mut summary = RestoreSummary::default();
    let mut handled: HashSet<String> = HashSet::new();
    let mut blocked: Vec<String> = Vec::new();

    if let Some(head) = &cp.git_head {
        let porcelain = run_git(&cp.workspace, &["status", "--porcelain", "-uall"])
            .ok_or_else(|| "git status failed while restoring checkpoint".to_owned())?;
        // Preflight: refuse full restore when any pre-existing path could not be snapshotted exactly.
        if !cp.unsnapshotted_pre_existing.is_empty() {
            let mut blocked: Vec<String> = cp.unsnapshotted_pre_existing.iter().cloned().collect();
            blocked.sort();
            blocked.dedup();
            return Err(format!(
                "Checkpoint restore refused for pre-existing unsnapshotted path(s): {}",
                blocked.join(", ")
            ));
        }

        for entry in crate::diff_view::parse_porcelain_status(&porcelain) {
            let Some(rel) = sanitize_rel_slash(&entry.path) else {
                blocked.push(format!("{} (unsafe path)", entry.path));
                continue;
            };
            let full = resolve_workspace_path(&cp.workspace, &rel)?;
            if let Some(pre) = cp.saved_files.get(&rel) {
                let cur = fs::read(&full).ok();
                if cur.as_deref() != Some(pre.as_slice()) {
                    if let Some(parent) = full.parent() {
                        fs::create_dir_all(parent)
                            .map_err(|e| format!("Failed creating parent for {rel}: {e}"))?;
                    }
                    fs::write(&full, pre).map_err(|e| format!("Failed restoring {rel}: {e}"))?;
                    summary.restored += 1;
                    summary.paths.push(full);
                }
                handled.insert(rel);
            } else if entry.is_untracked() && !cp.pre_existing_untracked.contains(&rel) {
                if full.is_file() {
                    fs::remove_file(&full).map_err(|e| format!("Failed removing {rel}: {e}"))?;
                    summary.removed += 1;
                    summary.paths.push(full);
                }
                handled.insert(rel);
            } else if cp.unsnapshotted_pre_existing.contains(&rel) {
                // Pre-existing file but no exact snapshot: refusing to guess prevents data loss.
                blocked.push(rel.clone());
                handled.insert(rel);
            } else if entry.is_untracked() {
                // Pre-existing untracked file without a snapshot should never be deleted.
                blocked.push(rel.clone());
                handled.insert(rel);
            } else {
                // Tracked file clean before the turn: restore from HEAD.
                let head_spec = format!("{head}:{rel}");
                let bytes = run_git_bytes(&cp.workspace, &["show", &head_spec])
                    .ok_or_else(|| format!("Missing HEAD snapshot for {rel}; refusing to guess"))?;
                if let Some(parent) = full.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|e| format!("Failed creating parent for {rel}: {e}"))?;
                }
                fs::write(&full, &bytes).map_err(|e| format!("Failed restoring {rel}: {e}"))?;
                summary.restored += 1;
                summary.paths.push(full);
                handled.insert(rel);
            }
        }
    } else {
        if !cp.unsnapshotted_pre_existing.is_empty() {
            let mut blocked: Vec<String> = cp.unsnapshotted_pre_existing.iter().cloned().collect();
            blocked.sort();
            blocked.dedup();
            return Err(format!(
                "Checkpoint restore refused for pre-existing unsnapshotted path(s): {}",
                blocked.join(", ")
            ));
        }
        for indexed in crate::explorer::index_workspace_files(&cp.workspace)
            .into_iter()
            .take(MAX_NONGIT_FILES)
        {
            let Some(rel) = sanitize_rel_slash(&indexed.rel) else {
                continue;
            };
            let existed_before = cp.pre_existing_untracked.contains(&rel)
                || cp.saved_files.contains_key(&rel)
                || cp.unsnapshotted_pre_existing.contains(&rel);
            if existed_before {
                continue;
            }
            let full = resolve_workspace_path(&cp.workspace, &rel)?;
            if full.is_file() {
                fs::remove_file(&full).map_err(|e| format!("Failed removing {rel}: {e}"))?;
                summary.removed += 1;
                summary.paths.push(full);
            }
        }
    }

    // Also restore any saved pre-turn files that were deleted or reverted to HEAD differently.
    for (rel, pre) in &cp.saved_files {
        let Some(safe_rel) = sanitize_rel_slash(rel) else {
            blocked.push(format!("{rel} (unsafe path)"));
            continue;
        };
        if handled.contains(&safe_rel) {
            continue;
        }
        let full = resolve_workspace_path(&cp.workspace, &safe_rel)?;
        let cur = fs::read(&full).ok();
        if cur.as_deref() != Some(pre.as_slice()) {
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed creating parent for {safe_rel}: {e}"))?;
            }
            fs::write(&full, pre).map_err(|e| format!("Failed restoring {safe_rel}: {e}"))?;
            summary.restored += 1;
            summary.paths.push(full);
        }
    }

    if !blocked.is_empty() {
        blocked.sort();
        blocked.dedup();
        return Err(format!(
            "Checkpoint restore refused for pre-existing unsnapshotted path(s): {}",
            blocked.join(", ")
        ));
    }

    Ok(summary)
}

/// Restores (or deletes if newly created) a single touched file back to the
/// exact pre-turn state captured in `cp`. Returns `Ok(true)` if the file was
/// removed and `Ok(false)` if its previous contents were written back.
pub fn restore_single_file(cp: &TurnCheckpoint, target: &Path) -> Result<bool, String> {
    let rel = rel_slash(&cp.workspace, target)
        .ok_or_else(|| format!("Path is outside workspace: {}", target.display()))?;
    let full = resolve_workspace_path(&cp.workspace, &rel)?;

    if cp.unsnapshotted_pre_existing.contains(&rel) {
        return Err(format!(
            "Refusing to restore pre-existing unsnapshotted path: {rel}"
        ));
    }

    if let Some(pre) = cp.saved_files.get(&rel) {
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed creating parent for {rel}: {e}"))?;
        }
        fs::write(&full, pre).map_err(|e| format!("Failed restoring {rel}: {e}"))?;
        return Ok(false);
    }

    if let Some(head) = &cp.git_head {
        // Only restore from HEAD when we know the path was not a pre-existing dirty/untracked
        // file lacking a snapshot. Unsnapshotted pre-existing paths are blocked above.
        let head_spec = format!("{head}:{rel}");
        if let Some(bytes) = run_git_bytes(&cp.workspace, &["show", &head_spec]) {
            // If this was a pre-existing tracked file (not in saved_files) we can't prove it was
            // clean at checkpoint time; refuse to guess.
            if cp.pre_existing_untracked.contains(&rel) {
                return Err(format!(
                    "Refusing to restore pre-existing unsnapshotted path: {rel}"
                ));
            }
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed creating parent for {rel}: {e}"))?;
            }
            fs::write(&full, &bytes).map_err(|e| format!("Failed restoring {rel}: {e}"))?;
            return Ok(false);
        }
    }

    if !cp.pre_existing_untracked.contains(&rel) && full.is_file() {
        fs::remove_file(&full).map_err(|e| format!("Failed removing {rel}: {e}"))?;
        return Ok(true);
    }

    Err(format!("No pre-turn snapshot available for {rel}."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        std::env::temp_dir().join(format!("velum-checkpoint-{name}-{nanos}"))
    }

    #[test]
    fn restore_refuses_unsnapshotted_preexisting_nongit_file() {
        let ws = temp_dir("nongit");
        fs::create_dir_all(&ws).unwrap();
        let file = ws.join("big.txt");
        fs::write(&file, "original").unwrap();

        let cp = TurnCheckpoint {
            id: 1,
            label: "t".into(),
            workspace: ws.clone(),
            git_head: None,
            saved_files: HashMap::new(),
            pre_existing_untracked: HashSet::from(["big.txt".to_string()]),
            unsnapshotted_pre_existing: HashSet::from(["big.txt".to_string()]),
            touched_files: vec![file.clone()],
        };

        fs::write(&file, "agent changed").unwrap();
        let err = restore_checkpoint(&cp).unwrap_err();
        assert!(err.contains("unsnapshotted"));
        assert_eq!(fs::read_to_string(&file).unwrap(), "agent changed");

        let _ = fs::remove_dir_all(ws);
    }

    #[test]
    fn restore_single_file_rejects_workspace_escape() {
        let ws = temp_dir("escape");
        fs::create_dir_all(&ws).unwrap();
        let outside = ws.parent().unwrap().join("outside.txt");
        fs::write(&outside, "keep").unwrap();

        let cp = TurnCheckpoint {
            id: 1,
            label: "t".into(),
            workspace: ws.clone(),
            git_head: None,
            saved_files: HashMap::new(),
            pre_existing_untracked: HashSet::new(),
            unsnapshotted_pre_existing: HashSet::new(),
            touched_files: vec![],
        };

        let err = restore_single_file(&cp, &ws.join("../outside.txt")).unwrap_err();
        assert!(err.contains("outside workspace") || err.contains("unsafe"));
        assert_eq!(fs::read_to_string(&outside).unwrap(), "keep");

        let _ = fs::remove_file(outside);
        let _ = fs::remove_dir_all(ws);
    }
}
