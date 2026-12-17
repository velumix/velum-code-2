//! Pure-Rust Git Worktree Manager shared by VelumCode's Git panel and
//! the Autonomous Beads Convoy Runner.
//!
//! Lists, creates, removes, and prunes linked git worktrees cleanly off-thread
//! (with `CREATE_NO_WINDOW` on Windows) and resolves any linked worktree back
//! to its canonical main repository root so `.beads/` stays single-source-of-truth.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitWorktree {
    pub path: String,
    pub head: String,
    pub branch: Option<String>,
    pub is_bare: bool,
    pub is_detached: bool,
    pub is_locked: bool,
    pub prunable: bool,
    pub is_main: bool,
}

fn run_git(workspace: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.args(["-c", "core.quotePath=false", "--no-optional-locks", "-C"])
        .arg(workspace)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd
        .output()
        .map_err(|e| format!("Failed running git: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(if err.is_empty() {
            format!("git {} failed", args.first().copied().unwrap_or_default())
        } else {
            err
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Parses `git worktree list --porcelain` output into structured entries.
pub fn parse_worktree_porcelain(raw: &str) -> Vec<GitWorktree> {
    let mut out = Vec::new();
    let mut current: Option<GitWorktree> = None;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if let Some(wt) = current.take() {
                out.push(wt);
            }
            continue;
        }
        if let Some(path) = trimmed.strip_prefix("worktree ") {
            if let Some(wt) = current.take() {
                out.push(wt);
            }
            let is_main = out.is_empty();
            current = Some(GitWorktree {
                path: path.trim().to_owned(),
                head: String::new(),
                branch: None,
                is_bare: false,
                is_detached: false,
                is_locked: false,
                prunable: false,
                is_main,
            });
            continue;
        }
        if let Some(wt) = current.as_mut() {
            if let Some(head) = trimmed.strip_prefix("HEAD ") {
                wt.head = head.trim().to_owned();
            } else if let Some(branch) = trimmed.strip_prefix("branch ") {
                let short = branch
                    .trim()
                    .strip_prefix("refs/heads/")
                    .unwrap_or(branch.trim());
                wt.branch = Some(short.to_owned());
            } else if trimmed == "bare" {
                wt.is_bare = true;
            } else if trimmed == "detached" {
                wt.is_detached = true;
            } else if trimmed == "locked" || trimmed.starts_with("locked ") {
                wt.is_locked = true;
            } else if trimmed == "prunable" || trimmed.starts_with("prunable ") {
                wt.prunable = true;
            }
        }
    }
    if let Some(wt) = current {
        out.push(wt);
    }
    out
}

/// Lists all git worktrees belonging to `workspace`'s repository.
pub fn list_worktrees(workspace: &Path) -> Result<Vec<GitWorktree>, String> {
    let out = run_git(workspace, &["worktree", "list", "--porcelain"])?;
    Ok(parse_worktree_porcelain(&out))
}

fn is_windows_reserved_name(segment: &str) -> bool {
    let stem = segment.split('.').next().unwrap_or(segment);
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    if let Some(rest) = raw.strip_prefix("//?/UNC/") {
        return PathBuf::from(format!("//{rest}"));
    }
    if let Some(rest) = raw.strip_prefix("//?/") {
        return PathBuf::from(rest);
    }
    path
}

fn normalize_compare_key(path: &Path) -> String {
    let resolved = std::fs::canonicalize(path)
        .map(strip_verbatim_prefix)
        .unwrap_or_else(|_| strip_verbatim_prefix(path.to_path_buf()));
    let mut s = resolved.to_string_lossy().replace('\\', "/");
    while s.len() > 1 && s.ends_with('/') {
        s.pop();
    }
    #[cfg(windows)]
    {
        s.make_ascii_lowercase();
    }
    s
}

/// Validates a branch name against unsafe characters / git ref hazards.
pub fn validate_branch_name(branch: &str) -> Result<String, String> {
    let b = branch.trim();
    if b.is_empty() {
        return Err("Branch name cannot be empty.".into());
    }
    if b == "@"
        || b.starts_with('-')
        || b.starts_with('/')
        || b.starts_with('.')
        || b.contains("..")
        || b.contains("//")
        || b.contains("/.")
        || b.contains("@{")
        || b.contains('\\')
        || b.contains('~')
        || b.contains('^')
        || b.contains(':')
        || b.contains('?')
        || b.contains('*')
        || b.contains('[')
        || b.ends_with('/')
        || b.ends_with('.')
        || b.ends_with(".lock")
        || b.chars().any(|c| c.is_ascii_control() || c.is_whitespace())
    {
        return Err(format!("Invalid git branch name: '{b}'"));
    }
    for segment in b.split('/') {
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || segment.ends_with(".lock")
            || is_windows_reserved_name(segment)
        {
            return Err(format!("Invalid git branch name: '{b}'"));
        }
    }
    Ok(b.to_owned())
}

fn validate_base_ref(base_ref: &str) -> Result<&str, String> {
    let r = base_ref.trim();
    if r.is_empty() {
        return Err("Base ref cannot be empty.".into());
    }
    if r == "@"
        || r.starts_with('-')
        || r.starts_with('/')
        || r.ends_with('/')
        || r.ends_with('.')
        || r.ends_with(".lock")
        || r.contains("..")
        || r.contains("//")
        || r.contains("/.")
        || r.contains("@{")
        || r.contains('\\')
        || r.contains(':')
        || r.contains('?')
        || r.contains('*')
        || r.contains('[')
        || r.chars().any(|c| c.is_ascii_control() || c.is_whitespace())
    {
        return Err(format!("Invalid git base ref: '{r}'"));
    }
    Ok(r)
}

fn validate_target_path(target_path: &Path) -> Result<String, String> {
    let path_str = target_path.to_string_lossy().into_owned();
    let trimmed = path_str.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || target_path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with('-'))
    {
        return Err(format!("Invalid worktree target path: '{path_str}'"));
    }
    Ok(path_str)
}

/// Adds a new linked git worktree at `target_path` on `branch`.
/// If `create_branch` is true, creates `-b <branch>` starting from `base_ref` (or `HEAD`).
pub fn add_worktree(
    workspace: &Path,
    target_path: &Path,
    branch: &str,
    base_ref: Option<&str>,
    create_branch: bool,
) -> Result<GitWorktree, String> {
    let branch = validate_branch_name(branch)?;
    let path_str = validate_target_path(target_path)?;
    let base = base_ref
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(validate_base_ref)
        .transpose()?;
    if let Some(parent) = target_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Could not create worktree parent directory: {e}"))?;
    }

    let mut args: Vec<&str> = vec!["worktree", "add"];
    if create_branch {
        args.push("-b");
        args.push(&branch);
        args.push("--");
        args.push(&path_str);
        if let Some(b) = base {
            args.push(b);
        }
    } else {
        args.push("--");
        args.push(&path_str);
        args.push(&branch);
    }

    run_git(workspace, &args)?;
    let list = list_worktrees(workspace)?;
    let target_key = normalize_compare_key(target_path);
    if let Some(found) = list
        .into_iter()
        .find(|wt| normalize_compare_key(Path::new(&wt.path)) == target_key)
    {
        return Ok(found);
    }
    Ok(GitWorktree {
        path: path_str,
        head: String::new(),
        branch: Some(branch),
        is_bare: false,
        is_detached: false,
        is_locked: false,
        prunable: false,
        is_main: false,
    })
}

/// Removes a linked git worktree cleanly (refuses removing the main worktree
/// or any path not registered as a linked worktree of `workspace`).
pub fn remove_worktree(workspace: &Path, target_path: &Path, force: bool) -> Result<(), String> {
    validate_target_path(target_path)?;
    let list = list_worktrees(workspace)?;
    let target_key = normalize_compare_key(target_path);
    let matched = list
        .into_iter()
        .find(|wt| normalize_compare_key(Path::new(&wt.path)) == target_key)
        .ok_or_else(|| {
            "Target path is not a registered linked git worktree for this repository.".to_owned()
        })?;
    if matched.is_main {
        return Err("Cannot remove the primary repository worktree.".into());
    }
    if matched.path.trim().is_empty() || matched.path.trim().starts_with('-') {
        return Err(format!(
            "Invalid registered worktree path: '{}'",
            matched.path
        ));
    }
    let mut args = vec!["worktree", "remove"];
    if force {
        args.push("--force");
    }
    args.push("--");
    args.push(&matched.path);
    run_git(workspace, &args)?;
    Ok(())
}

/// Prunes stale worktree administrative files (`git worktree prune`).
pub fn prune_worktrees(workspace: &Path) -> Result<String, String> {
    run_git(workspace, &["worktree", "prune", "-v"])
}

/// Resolves a linked git worktree back to the main repository root directory so
/// tools like Velum Beads share a single canonical `.beads/` store across all worktrees.
pub fn resolve_git_common_root(workspace: &Path) -> Option<PathBuf> {
    let common_raw = run_git(workspace, &["rev-parse", "--git-common-dir"]).ok()?;
    let trimmed = common_raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let common_path = {
        let p = PathBuf::from(trimmed);
        if p.is_absolute() {
            p
        } else {
            workspace.join(p)
        }
    };
    let canon = strip_verbatim_prefix(std::fs::canonicalize(&common_path).unwrap_or(common_path));
    // Standard layout: `<repo_root>/.git` -> parent is `<repo_root>`.
    if canon.file_name().and_then(|n| n.to_str()) == Some(".git") {
        canon.parent().map(Path::to_path_buf)
    } else {
        None
    }
}

/// Computes a clean default directory path for a new sibling/managed worktree.
pub fn suggest_worktree_path(workspace: &Path, branch: &str) -> PathBuf {
    let slug: String = branch
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let slug = slug.trim_matches('-');
    let safe_slug = if slug.is_empty() {
        "worktree".to_owned()
    } else if is_windows_reserved_name(slug) {
        format!("wt-{slug}")
    } else {
        slug.to_owned()
    };
    workspace.join(".beads").join("worktrees").join(safe_slug)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_git_worktree_porcelain_output() {
        let raw = concat!(
            "worktree C:/repo/main\n",
            "HEAD 1111111111111111111111111111111111111111\n",
            "branch refs/heads/main\n",
            "\n",
            "worktree C:/repo/main/.beads/worktrees/vb-1234\n",
            "HEAD 2222222222222222222222222222222222222222\n",
            "branch refs/heads/velum/bead-vb-1234\n",
            "locked agent active\n",
            "\n",
            "worktree C:/repo/detached\n",
            "HEAD 3333333333333333333333333333333333333333\n",
            "detached\n",
            "prunable gitdir file points to non-existent location\n",
        );
        let list = parse_worktree_porcelain(raw);
        assert_eq!(list.len(), 3);
        assert!(list[0].is_main);
        assert_eq!(list[0].branch.as_deref(), Some("main"));
        assert!(!list[1].is_main);
        assert!(list[1].is_locked);
        assert_eq!(list[1].branch.as_deref(), Some("velum/bead-vb-1234"));
        assert!(list[2].is_detached);
        assert!(list[2].prunable);
    }

    #[test]
    fn validates_branch_names_and_suggests_safe_paths() {
        assert!(validate_branch_name("feat/worktrees").is_ok());
        assert!(validate_branch_name("velum/bead-vb-1234").is_ok());
        assert!(validate_branch_name("-bad").is_err());
        assert!(validate_branch_name("a..b").is_err());
        assert!(validate_branch_name("bad branch").is_err());
        assert!(validate_branch_name("@").is_err());
        assert!(validate_branch_name("foo@{1}").is_err());
        assert!(validate_branch_name("a//b").is_err());
        assert!(validate_branch_name("/leading").is_err());
        assert!(validate_branch_name("feat/.hidden").is_err());
        assert!(validate_branch_name("bad\x07ctrl").is_err());
        assert!(validate_branch_name("CON").is_err());
        assert!(validate_branch_name("feat/nul").is_err());
        assert!(validate_branch_name("COM1").is_err());
        assert!(validate_branch_name("lpt9.txt").is_err());
        assert!(validate_branch_name("aux").is_err());
        assert!(validate_branch_name("prn").is_err());

        assert!(validate_base_ref("main").is_ok());
        assert!(validate_base_ref("origin/main").is_ok());
        assert!(validate_base_ref("HEAD~1").is_ok());
        assert!(validate_base_ref("--orphan").is_err());
        assert!(validate_base_ref("main..other").is_err());
        assert!(validate_base_ref("main branch").is_err());
        assert!(validate_base_ref("bad\x00ref").is_err());
        assert!(validate_target_path(Path::new("--force")).is_err());
        assert!(validate_target_path(Path::new("/tmp/-evil")).is_err());

        let ws = Path::new("C:/workspace/app");
        let suggested = suggest_worktree_path(ws, "feat/my-branch");
        assert!(suggested.ends_with(Path::new(".beads/worktrees/feat-my-branch")));
        let reserved = suggest_worktree_path(ws, "CON");
        assert!(reserved.ends_with(Path::new(".beads/worktrees/wt-CON")));
        let reserved_lower = suggest_worktree_path(ws, "nul");
        assert!(reserved_lower.ends_with(Path::new(".beads/worktrees/wt-nul")));
    }

    #[test]
    fn strips_windows_verbatim_prefixes() {
        assert_eq!(
            strip_verbatim_prefix(PathBuf::from(r"\\?\C:\repo\app")),
            PathBuf::from(r"C:\repo\app")
        );
        assert_eq!(
            strip_verbatim_prefix(PathBuf::from(r"\\?\UNC\server\share\repo")),
            PathBuf::from(r"\\server\share\repo")
        );
        assert_eq!(
            strip_verbatim_prefix(PathBuf::from("/tmp/repo")),
            PathBuf::from("/tmp/repo")
        );
    }

    #[test]
    fn creates_lists_resolves_and_removes_real_git_worktree() {
        let root = std::env::temp_dir().join(format!("velum-worktree-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();

        run_git(&repo, &["init", "-b", "main"]).unwrap();
        run_git(&repo, &["config", "user.email", "test@velum.local"]).unwrap();
        run_git(&repo, &["config", "user.name", "Velum Test"]).unwrap();
        std::fs::write(repo.join("README.md"), "hello\n").unwrap();
        run_git(&repo, &["add", "."]).unwrap();
        run_git(&repo, &["commit", "-m", "init"]).unwrap();

        let wt_dir = suggest_worktree_path(&repo, "velum/test-wt");
        let created = add_worktree(&repo, &wt_dir, "velum/test-wt", Some("main"), true).unwrap();
        assert_eq!(created.branch.as_deref(), Some("velum/test-wt"));
        assert!(wt_dir.join("README.md").is_file());

        let list = list_worktrees(&repo).unwrap();
        assert_eq!(list.len(), 2);

        // Linked worktree resolves back to the canonical main repo root without \\?\ prefix!
        let common_root = resolve_git_common_root(&wt_dir).expect("common root");
        assert!(!common_root.to_string_lossy().starts_with(r"\\?\"));
        assert_eq!(
            std::fs::canonicalize(&common_root).unwrap(),
            std::fs::canonicalize(&repo).unwrap()
        );

        // Main worktree and unregistered directories cannot be removed; linked worktree removes cleanly.
        assert!(remove_worktree(&repo, &repo, true).is_err());
        let unrelated = root.join("unrelated");
        std::fs::create_dir_all(&unrelated).unwrap();
        assert!(remove_worktree(&repo, &unrelated, true).is_err());
        remove_worktree(&repo, &wt_dir, true).unwrap();
        assert_eq!(list_worktrees(&repo).unwrap().len(), 1);

        let _ = std::fs::remove_dir_all(&root);
    }
}
