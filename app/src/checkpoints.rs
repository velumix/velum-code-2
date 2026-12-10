//! Lightweight pre-turn workspace checkpoints for safe one-click agent rollback.
//!
//! Captured immediately before each agent turn:
//! - In a Git repository: records `HEAD`, every currently modified/untracked
//!   file's exact bytes, and the set of pre-existing untracked files. On
//!   rollback, dirty files restore their exact pre-turn bytes, previously clean
//!   tracked files restore from `HEAD`, and newly created agent files are removed.
//! - Outside Git: snapshots open/small workspace text files directly.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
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
    let s = rel.to_string_lossy().replace('\\', "/");
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

fn read_small(path: &Path) -> Option<Vec<u8>> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_SNAPSHOT_FILE_BYTES {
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

    if git_head.is_some() {
        if let Some(porcelain) = run_git(workspace, &["status", "--porcelain", "-uall"]) {
            for entry in crate::diff_view::parse_porcelain_status(&porcelain) {
                if entry.is_untracked() {
                    pre_existing_untracked.insert(entry.path.clone());
                }
                let full = workspace.join(&entry.path);
                if let Some(bytes) = read_small(&full) {
                    saved_files.insert(entry.path, bytes);
                }
            }
        }
        // Also snapshot any open tabs in case they differ from disk or aren't tracked.
        for path in open_paths {
            if let Some(rel) = rel_slash(workspace, path) {
                if let std::collections::hash_map::Entry::Vacant(e) = saved_files.entry(rel) {
                    if let Some(bytes) = read_small(path) {
                        e.insert(bytes);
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
                }
            }
        }
        for indexed in crate::explorer::index_workspace_files(workspace)
            .into_iter()
            .take(MAX_NONGIT_FILES)
        {
            if !saved_files.contains_key(&indexed.rel) {
                if let Some(bytes) = read_small(&indexed.path) {
                    saved_files.insert(indexed.rel.clone(), bytes);
                    pre_existing_untracked.insert(indexed.rel);
                }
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
        touched_files: Vec::new(),
    }
}

/// Computes which files changed on disk compared to `cp` after a turn finishes.
pub fn compute_touched_files(cp: &TurnCheckpoint) -> Vec<PathBuf> {
    let mut touched = Vec::new();
    if let Some(head) = &cp.git_head {
        if let Some(porcelain) = run_git(&cp.workspace, &["status", "--porcelain", "-uall"]) {
            for entry in crate::diff_view::parse_porcelain_status(&porcelain) {
                let full = cp.workspace.join(&entry.path);
                if let Some(pre) = cp.saved_files.get(&entry.path) {
                    let cur = fs::read(&full).ok();
                    if cur.as_deref() != Some(pre.as_slice()) {
                        touched.push(full);
                    }
                } else if entry.is_untracked() {
                    if !cp.pre_existing_untracked.contains(&entry.path) {
                        touched.push(full);
                    }
                } else {
                    // Was clean at HEAD before the turn, now modified/deleted.
                    let head_spec = format!("{head}:{}", entry.path);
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
            let full = cp.workspace.join(rel);
            let cur = fs::read(&full).ok();
            if cur.as_deref() != Some(pre.as_slice()) {
                touched.push(full);
            }
        }
        for indexed in crate::explorer::index_workspace_files(&cp.workspace)
            .into_iter()
            .take(MAX_NONGIT_FILES)
        {
            if !cp.pre_existing_untracked.contains(&indexed.rel) {
                touched.push(indexed.path);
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

    if let Some(head) = &cp.git_head {
        let porcelain = run_git(&cp.workspace, &["status", "--porcelain", "-uall"])
            .ok_or_else(|| "git status failed while restoring checkpoint".to_owned())?;
        for entry in crate::diff_view::parse_porcelain_status(&porcelain) {
            let full = cp.workspace.join(&entry.path);
            if let Some(pre) = cp.saved_files.get(&entry.path) {
                let cur = fs::read(&full).ok();
                if cur.as_deref() != Some(pre.as_slice()) {
                    if let Some(parent) = full.parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    fs::write(&full, pre)
                        .map_err(|e| format!("Failed restoring {}: {e}", entry.path))?;
                    summary.restored += 1;
                    summary.paths.push(full);
                }
                handled.insert(entry.path);
            } else if entry.is_untracked() && !cp.pre_existing_untracked.contains(&entry.path) {
                if full.is_file() && fs::remove_file(&full).is_ok() {
                    summary.removed += 1;
                    summary.paths.push(full);
                }
                handled.insert(entry.path);
            } else {
                // Tracked file clean before the turn: restore from HEAD.
                let head_spec = format!("{head}:{}", entry.path);
                if let Some(bytes) = run_git_bytes(&cp.workspace, &["show", &head_spec]) {
                    if let Some(parent) = full.parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    fs::write(&full, &bytes)
                        .map_err(|e| format!("Failed restoring {}: {e}", entry.path))?;
                    summary.restored += 1;
                    summary.paths.push(full);
                    handled.insert(entry.path);
                }
            }
        }
    } else {
        for indexed in crate::explorer::index_workspace_files(&cp.workspace)
            .into_iter()
            .take(MAX_NONGIT_FILES)
        {
            if !cp.pre_existing_untracked.contains(&indexed.rel)
                && indexed.path.is_file()
                && fs::remove_file(&indexed.path).is_ok()
            {
                summary.removed += 1;
                summary.paths.push(indexed.path);
            }
        }
    }

    // Also restore any saved pre-turn files that were deleted or reverted to HEAD differently.
    for (rel, pre) in &cp.saved_files {
        if handled.contains(rel) {
            continue;
        }
        let full = cp.workspace.join(rel);
        let cur = fs::read(&full).ok();
        if cur.as_deref() != Some(pre.as_slice()) {
            if let Some(parent) = full.parent() {
                let _ = fs::create_dir_all(parent);
            }
            fs::write(&full, pre).map_err(|e| format!("Failed restoring {rel}: {e}"))?;
            summary.restored += 1;
            summary.paths.push(full);
        }
    }

    Ok(summary)
}

/// Restores (or deletes if newly created) a single touched file back to the
/// exact pre-turn state captured in `cp`. Returns `Ok(true)` if the file was
/// removed and `Ok(false)` if its previous contents were written back.
pub fn restore_single_file(cp: &TurnCheckpoint, target: &Path) -> Result<bool, String> {
    let rel = rel_slash(&cp.workspace, target)
        .ok_or_else(|| format!("Path is outside workspace: {}", target.display()))?;
    let full = cp.workspace.join(&rel);

    if let Some(pre) = cp.saved_files.get(&rel) {
        if let Some(parent) = full.parent() {
            let _ = fs::create_dir_all(parent);
        }
        fs::write(&full, pre).map_err(|e| format!("Failed restoring {rel}: {e}"))?;
        return Ok(false);
    }

    if let Some(head) = &cp.git_head {
        let head_spec = format!("{head}:{rel}");
        if let Some(bytes) = run_git_bytes(&cp.workspace, &["show", &head_spec]) {
            if let Some(parent) = full.parent() {
                let _ = fs::create_dir_all(parent);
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

    #[test]
    fn captures_diffs_and_restores_nongit_checkpoint() {
        let dir = std::env::temp_dir().join(format!(
            "velum-checkpoint-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let file_a = dir.join("main.rs");
        fs::write(&file_a, "fn main() { println!(\"v1\"); }\n").unwrap();

        let cp = capture_checkpoint(&dir, "Refactor main".into(), std::slice::from_ref(&file_a));

        // Simulate agent editing file_a and creating a new file_b.
        fs::write(&file_a, "fn main() { println!(\"v2\"); }\n").unwrap();
        let file_b = dir.join("extra.rs");
        fs::write(&file_b, "pub fn extra() {}\n").unwrap();

        let touched = compute_touched_files(&cp);
        assert_eq!(touched.len(), 2);

        let summary = restore_checkpoint(&cp).unwrap();
        assert_eq!(summary.restored, 1);
        assert_eq!(summary.removed, 1);
        assert_eq!(
            fs::read_to_string(&file_a).unwrap(),
            "fn main() { println!(\"v1\"); }\n"
        );
        assert!(!file_b.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn restores_single_file_without_touching_sibling_edits() {
        let dir = std::env::temp_dir().join(format!(
            "velum-checkpoint-single-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let file_a = dir.join("a.rs");
        let file_b = dir.join("b.rs");
        fs::write(&file_a, "v1 a\n").unwrap();
        fs::write(&file_b, "v1 b\n").unwrap();

        let cp = capture_checkpoint(&dir, "Edit both".into(), &[file_a.clone(), file_b.clone()]);
        fs::write(&file_a, "v2 a\n").unwrap();
        fs::write(&file_b, "v2 b\n").unwrap();
        let file_c = dir.join("c.rs");
        fs::write(&file_c, "new c\n").unwrap();

        assert!(!restore_single_file(&cp, &file_a).unwrap());
        assert_eq!(fs::read_to_string(&file_a).unwrap(), "v1 a\n");
        assert_eq!(fs::read_to_string(&file_b).unwrap(), "v2 b\n");

        assert!(restore_single_file(&cp, &file_c).unwrap());
        assert!(!file_c.exists());
        assert_eq!(fs::read_to_string(&file_b).unwrap(), "v2 b\n");

        let _ = fs::remove_dir_all(&dir);
    }
}
