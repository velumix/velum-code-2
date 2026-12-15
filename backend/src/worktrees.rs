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

/// Validates a branch name against unsafe characters / git ref hazards.
pub fn validate_branch_name(branch: &str) -> Result<String, String> {
    let b = branch.trim();
    if b.is_empty() {
        return Err("Branch name cannot be empty.".into());
    }
    if b.starts_with('-')
        || b.contains("..")
        || b.contains('\\')
        || b.contains(' ')
        || b.contains('~')
        || b.contains('^')
        || b.contains(':')
        || b.contains('?')
        || b.contains('*')
        || b.contains('[')
        || b.ends_with('/')
        || b.ends_with('.')
        || b.ends_with(".lock")
    {
        return Err(format!("Invalid git branch name: '{b}'"));
    }
    Ok(b.to_owned())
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
    if let Some(parent) = target_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Could not create worktree parent directory: {e}"))?;
    }
    let path_str = target_path.to_string_lossy().into_owned();
    let base = base_ref.map(str::trim).filter(|s| !s.is_empty());

    let mut args: Vec<&str> = vec!["worktree", "add"];
    if create_branch {
        args.push("-b");
        args.push(&branch);
        args.push(&path_str);
        if let Some(b) = base {
            args.push(b);
        }
    } else {
        args.push(&path_str);
        args.push(&branch);
    }

    run_git(workspace, &args)?;
    let list = list_worktrees(workspace)?;
    let target_canon =
        std::fs::canonicalize(target_path).unwrap_or_else(|_| target_path.to_path_buf());
    if let Some(found) = list.into_iter().find(|wt| {
        let wt_canon = std::fs::canonicalize(&wt.path).unwrap_or_else(|_| PathBuf::from(&wt.path));
        wt_canon == target_canon
    }) {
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

/// Removes a linked git worktree cleanly (refuses removing the main worktree).
pub fn remove_worktree(workspace: &Path, target_path: &Path, force: bool) -> Result<(), String> {
    let target_canon =
        std::fs::canonicalize(target_path).unwrap_or_else(|_| target_path.to_path_buf());
    if let Ok(list) = list_worktrees(workspace) {
        if let Some(main_wt) = list.iter().find(|w| w.is_main) {
            let main_canon = std::fs::canonicalize(&main_wt.path)
                .unwrap_or_else(|_| PathBuf::from(&main_wt.path));
            if main_canon == target_canon {
                return Err("Cannot remove the primary repository worktree.".into());
            }
        }
    }
    let path_str = target_path.to_string_lossy().into_owned();
    let mut args = vec!["worktree", "remove"];
    if force {
        args.push("--force");
    }
    args.push(&path_str);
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
    let canon = std::fs::canonicalize(&common_path).unwrap_or(common_path);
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
    let slug = if slug.is_empty() { "worktree" } else { slug };
    workspace.join(".beads").join("worktrees").join(slug)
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
        assert!(validate_branch_name("-bad").is_err());
        assert!(validate_branch_name("a..b").is_err());
        assert!(validate_branch_name("bad branch").is_err());

        let ws = Path::new("C:/workspace/app");
        let suggested = suggest_worktree_path(ws, "feat/my-branch");
        assert!(suggested.ends_with(Path::new(".beads/worktrees/feat-my-branch")));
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

        // Linked worktree resolves back to the canonical main repo root!
        let common_root = resolve_git_common_root(&wt_dir).expect("common root");
        assert_eq!(
            std::fs::canonicalize(&common_root).unwrap(),
            std::fs::canonicalize(&repo).unwrap()
        );

        // Main worktree cannot be removed; linked worktree removes cleanly.
        assert!(remove_worktree(&repo, &repo, true).is_err());
        remove_worktree(&repo, &wt_dir, true).unwrap();
        assert_eq!(list_worktrees(&repo).unwrap().len(), 1);

        let _ = std::fs::remove_dir_all(&root);
    }
}
