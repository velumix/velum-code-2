use super::*;

fn run_git(
    operation: &str,
    repository: &Path,
    args: &[&str],
    paths: &[PathBuf],
    cap: usize,
) -> Result<(String, bool), String> {
    // Read-only Git inspection. safe.directory applies to this repository for
    // this command only; global configuration, ownership, commits and files
    // are never changed.
    let mut cmd = std::process::Command::new("git");
    cmd.arg("-c")
        .arg(format!("safe.directory={}", repository.display()))
        .args(["-c", "core.fsmonitor=false"])
        .arg("--no-optional-locks")
        .args(args);
    if !paths.is_empty() {
        cmd.arg("--");
        for path in paths {
            cmd.arg(path);
        }
    }
    cmd.current_dir(repository)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let mut child = cmd
        .spawn()
        .map_err(|_| "Git is unavailable on the host PATH.".to_string())?;
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("Git did not provide an output pipe.".to_string());
    };
    let Some(stderr) = child.stderr.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("Git did not provide an error pipe.".to_string());
    };
    let out = std::thread::spawn(move || read_bounded(stdout, cap));
    // Retain a short stderr excerpt so failures name the cause (unknown
    // revision, locked index, corrupt repo) instead of only an exit code.
    // Stderr never carries config contents; only Git's own diagnostics.
    let err = std::thread::spawn(move || read_bounded(stderr, 1024));
    let started = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            _ => {}
        }
        if started.elapsed() > std::time::Duration::from_secs(10) {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    };
    let output = out
        .join()
        .map_err(|_| format!("Cannot collect Git {operation}."))??;
    let detail = err
        .join()
        .map(|r| r.unwrap_or_default())
        .unwrap_or_default();
    let status = status.ok_or(format!(
        "Git {operation} timed out or could not be monitored; no Git configuration was changed."
    ))?;
    if !status.success() {
        let reason: String = String::from_utf8_lossy(&detail.0)
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .take(3)
            .collect::<Vec<_>>()
            .join(" ");
        let reason = reason.chars().take(300).collect::<String>();
        return Err(if reason.is_empty() {
            format!(
                "Git {operation} failed (exit {:?}); no Git configuration was changed.",
                status.code()
            )
        } else {
            format!(
                "Git {operation} failed (exit {:?}): {reason}; no Git configuration was changed.",
                status.code()
            )
        });
    }
    let text = String::from_utf8_lossy(&output.0);
    let mut end = text.len().min(cap);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    Ok((text[..end].to_string(), output.1 || end < text.len()))
}

pub fn git_status(root: &Path) -> Result<Value, String> {
    let repository = repository_root(root).ok_or("No Git repository detected.")?;
    let (status, truncated) = run_git(
        "status",
        &repository,
        &["status", "--short", "--branch", "--untracked-files=normal"],
        &[root.to_path_buf()],
        24000,
    )?;
    Ok(
        json!({"status":status,"truncated":truncated,"trust":"Selected repository only, for this command.","global_config_changed":false}),
    )
}

pub fn git_branches(root: &Path) -> Result<Value, String> {
    let repository = repository_root(root).ok_or("No Git repository detected.")?;
    let (current, _) = run_git(
        "branch",
        &repository,
        &["branch", "--show-current"],
        &[],
        4096,
    )?;
    let (locals, truncated) = run_git(
        "branch",
        &repository,
        &[
            "branch",
            "--format=%(refname:short)|%(upstream:short)|%(objectname:short)",
        ],
        &[],
        24000,
    )?;
    let branches: Vec<Value> = locals
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, '|');
            let name = parts.next().unwrap_or("");
            if name.is_empty() {
                return None;
            }
            Some(json!({
                "name": name,
                "upstream": parts.next().unwrap_or(""),
                "head": parts.next().unwrap_or(""),
            }))
        })
        .collect();
    Ok(json!({
        "root": repository.display().to_string(),
        "current": current.trim(),
        "branches": branches,
        "truncated": truncated,
        "trust": "Selected repository only, for this command.",
        "global_config_changed": false,
    }))
}

fn check_revision(base: &str) -> Result<&str, String> {
    if base.is_empty() {
        return Ok("HEAD");
    }
    let safe = !base.starts_with('-')
        && base.chars().all(|c| {
            c.is_alphanumeric()
                || matches!(c, '/' | '.' | '_' | '-' | '@' | '{' | '}' | '~' | '^' | '+')
        });
    if !safe {
        return Err("Unknown or unsafe Git revision.".into());
    }
    Ok(base)
}

fn check_diff_path(relative: &str) -> Result<PathBuf, String> {
    // Syntactic checks only: deleted files no longer exist, so resolve()
    // (which requires filesystem access) cannot validate them. The path is
    // passed to Git after `--`, so it is never interpreted as an option.
    let path = Path::new(relative);
    if relative.is_empty()
        || path.is_absolute()
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(
            "Use a relative path inside the selected project; parent traversal is unavailable."
                .into(),
        );
    }
    for component in path.components() {
        if let Component::Normal(name) = component {
            let name_text = name.to_string_lossy();
            if name_text.eq_ignore_ascii_case(".git")
                || name_text.contains(':')
                || name_text.ends_with(['.', ' '])
            {
                return Err(
                    "Git metadata, alternate streams and ambiguous Windows paths are unavailable."
                        .into(),
                );
            }
        }
    }
    Ok(path.to_path_buf())
}

/// Unified diff of an untracked working-tree file, synthesized from disk
/// because `git diff <base>` is blind to files outside the index. Bounded to
/// `cap` bytes; longer files are cut with `truncated` set. Binary files keep
/// Git's own `Binary files ... differ` phrasing instead of dumped bytes.
fn untracked_diff(repository: &Path, relative: &str, cap: usize) -> Option<(String, bool)> {
    let disk = repository.join(Path::new(relative));
    let actual = fs::canonicalize(&disk).ok()?;
    let canonical_repo = fs::canonicalize(repository).unwrap_or_else(|_| repository.to_path_buf());
    if !actual.starts_with(&canonical_repo) || !actual.is_file() {
        return None;
    }
    // Only synthesize for files Git really doesn't track. A tracked file with
    // no diff against `base` is unmodified, never a whole new file.
    let tracked = run_git(
        "diff",
        repository,
        &["ls-files", "--error-unmatch", "--", relative],
        &[],
        256,
    )
    .is_ok();
    if tracked {
        return None;
    }
    let file = fs::File::open(&actual).ok()?;
    let mut bytes = Vec::new();
    file.take(cap as u64 + 1).read_to_end(&mut bytes).ok()?;
    let truncated = bytes.len() > cap;
    bytes.truncate(cap);
    let display = relative.replace('\\', "/");
    if bytes.contains(&0) {
        return Some((
            format!(
                "diff --git a/{display} b/{display}\nnew file mode 100644\nBinary files /dev/null and b/{display} differ\n"
            ),
            truncated,
        ));
    }
    let text = String::from_utf8_lossy(&bytes);
    // Keep line endings out of the added lines so the diff stays parseable.
    let lines: Vec<&str> = text.lines().collect();
    let mut out = format!(
        "diff --git a/{display} b/{display}\nnew file mode 100644\n--- /dev/null\n+++ b/{display}\n@@ -0,0 +1,{} @@\n",
        lines.len().max(1)
    );
    for line in &lines {
        out.push('+');
        out.push_str(line);
        out.push('\n');
        if out.len() >= cap {
            break;
        }
    }
    if lines.is_empty() {
        out.push('\n');
    }
    let truncated = truncated || out.len() >= cap;
    if out.len() > cap {
        let mut end = cap;
        while !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
    }
    Some((out, truncated))
}

pub fn git_diff(root: &Path, base: &str, relative: Option<&str>) -> Result<Value, String> {
    let repository = repository_root(root).ok_or("No Git repository detected.")?;
    let base = check_revision(base)?.to_string();
    let mut paths = vec![root.to_path_buf()];
    if let Some(relative) = relative {
        if !relative.is_empty() {
            paths.push(check_diff_path(relative)?);
        }
    }
    // Without a file path this returns `--stat` for the overview; with one it
    // returns the unified diff of that file. `path` is repository-relative.
    // `--find-renames` keeps moved files on one diff line instead of an
    // add/delete pair with no link between them.
    let diff_result = if relative.is_some_and(|r| !r.is_empty()) {
        run_git(
            "diff",
            &repository,
            &[
                "diff",
                "--no-color",
                "--no-ext-diff",
                "--find-renames",
                "-U3",
                &base,
            ],
            &paths,
            24000,
        )
        .or_else(|err| {
            if base == "HEAD"
                && (err.contains("unknown revision") || err.contains("ambiguous argument 'HEAD'"))
            {
                run_git(
                    "diff",
                    &repository,
                    &[
                        "diff",
                        "--no-color",
                        "--no-ext-diff",
                        "--find-renames",
                        "-U3",
                    ],
                    &paths,
                    24000,
                )
            } else {
                Err(err)
            }
        })
    } else {
        run_git(
            "diff",
            &repository,
            &[
                "diff",
                "--no-color",
                "--find-renames",
                "--stat=200,200",
                &base,
            ],
            &paths,
            24000,
        )
        .or_else(|err| {
            if base == "HEAD"
                && (err.contains("unknown revision") || err.contains("ambiguous argument 'HEAD'"))
            {
                run_git(
                    "diff",
                    &repository,
                    &["diff", "--no-color", "--find-renames", "--stat=200,200"],
                    &paths,
                    24000,
                )
            } else {
                Err(err)
            }
        })
    };
    let (text, truncated) = diff_result?;
    if relative.is_some_and(|r| !r.is_empty()) && text.trim().is_empty() {
        let name = relative.unwrap_or("");
        // `git diff` prints nothing for untracked files; render the new file
        // as added lines so the panel has a proper diff to show.
        if let Some((synthetic, cut)) = untracked_diff(&repository, name, 24000) {
            return Ok(json!({
                "base": base,
                "path": name,
                "diff": synthetic,
                "truncated": cut,
                "untracked": true,
                "trust": "Selected repository only, for this command.",
                "global_config_changed": false,
            }));
        }
    }
    Ok(json!({
        "base": base,
        "path": relative.unwrap_or(""),
        "diff": text,
        "truncated": truncated,
        "untracked": false,
        "trust": "Selected repository only, for this command.",
        "global_config_changed": false,
    }))
}

pub fn git_log(root: &Path, limit: usize) -> Result<Value, String> {
    // Recent commits for the Git panel and the git_log agent tool.
    // Read-only; same per-command safe.directory confinement as git_diff.
    let repository = repository_root(root).ok_or("No Git repository detected.")?;
    let limit = limit.clamp(1, 50);
    let limit_arg = format!("-n{limit}");
    let (text, truncated) = run_git(
        "log",
        &repository,
        &[
            "log",
            "--format=%H%x1f%h%x1f%an%x1f%ad%x1f%s",
            "--date=short",
            &limit_arg,
        ],
        &[],
        24000,
    )?;
    let commits: Vec<Value> = text
        .lines()
        .filter_map(|line| {
            if line.is_empty() {
                return None;
            }
            let mut parts = line.splitn(5, '\x1f');
            let hash = parts.next().unwrap_or("");
            let short = parts.next().unwrap_or("");
            let author = parts.next().unwrap_or("");
            let date = parts.next().unwrap_or("");
            let subject = parts.next().unwrap_or("");
            if hash.is_empty() || short.is_empty() {
                return None;
            }
            Some(json!({
                "hash": hash,
                "short": short,
                "author": author.chars().take(120).collect::<String>(),
                "date": date,
                "subject": subject.chars().take(240).collect::<String>(),
            }))
        })
        .collect();
    Ok(json!({
        "commits": commits,
        "truncated": truncated,
        "trust": "Selected repository only, for this command.",
        "global_config_changed": false,
    }))
}

pub fn git_sync(root: &Path) -> Result<Value, String> {
    // Ahead/behind of HEAD against its upstream. Missing upstream or a
    // detached HEAD is a settled zero, never an error, so the Git panel can
    // keep showing branches and status.
    let repository = repository_root(root).ok_or("No Git repository detected.")?;
    let (upstream, _) = run_git(
        "upstream",
        &repository,
        &[
            "rev-parse",
            "--abbrev-ref",
            "--symbolic-full-name",
            "@{upstream}",
        ],
        &[],
        1024,
    )
    .unwrap_or_default();
    let upstream = upstream.trim().to_string();
    if upstream.is_empty() {
        return Ok(json!({"upstream": "", "ahead": 0, "behind": 0}));
    }
    let range = format!("HEAD...{upstream}");
    let (counts, _) = run_git(
        "sync",
        &repository,
        &["rev-list", "--left-right", "--count", &range],
        &[],
        1024,
    )
    .unwrap_or_default();
    let mut numbers = counts
        .split_whitespace()
        .filter_map(|n| n.parse::<u64>().ok());
    Ok(json!({
        "upstream": upstream,
        "ahead": numbers.next().unwrap_or(0),
        "behind": numbers.next().unwrap_or(0),
    }))
}

pub fn git_remote_url(root: &Path) -> Result<Option<String>, String> {
    let repository = repository_root(root).ok_or("No Git repository detected.")?;
    let (url, _) = run_git(
        "remote",
        &repository,
        &["config", "--get", "remote.origin.url"],
        &[],
        1024,
    )
    .unwrap_or_default();
    let url = url.trim().to_string();
    if url.is_empty() {
        Ok(None)
    } else {
        Ok(Some(url))
    }
}

fn run_git_write(
    operation: &str,
    repository: &Path,
    args: &[&str],
    paths: &[PathBuf],
    timeout_secs: u64,
) -> Result<String, String> {
    let mut cmd = std::process::Command::new("git");
    cmd.arg("-c")
        .arg(format!("safe.directory={}", repository.display()))
        .args(["-c", "core.fsmonitor=false"])
        .args(args);
    if !paths.is_empty() {
        cmd.arg("--");
        for path in paths {
            cmd.arg(path);
        }
    }
    cmd.current_dir(repository)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let mut child = cmd
        .spawn()
        .map_err(|_| "Git is unavailable on the host PATH.".to_string())?;
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("Git did not provide an output pipe.".to_string());
    };
    let Some(stderr) = child.stderr.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("Git did not provide an error pipe.".to_string());
    };
    let out = std::thread::spawn(move || read_bounded(stdout, 16_000));
    let err = std::thread::spawn(move || read_bounded(stderr, 8_000));
    let started = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            _ => {}
        }
        if started.elapsed() > std::time::Duration::from_secs(timeout_secs) {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    };
    let output = out
        .join()
        .map_err(|_| format!("Cannot collect Git {operation} output."))??;
    let detail = err
        .join()
        .map(|r| r.unwrap_or_default())
        .unwrap_or_default();
    let status = status.ok_or(format!("Git {operation} timed out."))?;
    let out_text = String::from_utf8_lossy(&output.0).trim().to_string();
    let err_text = String::from_utf8_lossy(&detail.0).trim().to_string();
    if !status.success() {
        let combined = if !err_text.is_empty() {
            err_text
        } else {
            out_text
        };
        let summary: String = combined
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .take(4)
            .collect::<Vec<_>>()
            .join(" ");
        return Err(if summary.is_empty() {
            format!("Git {operation} failed (exit {:?}).", status.code())
        } else {
            summary.chars().take(400).collect()
        });
    }
    Ok(if !out_text.is_empty() {
        out_text
    } else {
        err_text
    })
}

pub fn git_stage(root: &Path, relative: Option<&str>) -> Result<String, String> {
    let repository = repository_root(root).ok_or("No Git repository detected.")?;
    if let Some(rel) = relative.filter(|s| !s.trim().is_empty()) {
        let checked = check_diff_path(rel)?;
        run_git_write("add", &repository, &["add"], &[checked], 15)
    } else {
        run_git_write("add", &repository, &["add", "-A"], &[], 15)
    }
}

pub fn git_unstage(root: &Path, relative: Option<&str>) -> Result<String, String> {
    let repository = repository_root(root).ok_or("No Git repository detected.")?;
    if let Some(rel) = relative.filter(|s| !s.trim().is_empty()) {
        let checked = check_diff_path(rel)?;
        run_git_write("reset", &repository, &["reset", "HEAD"], &[checked], 15)
    } else {
        run_git_write("reset", &repository, &["reset", "HEAD"], &[], 15)
    }
}

pub fn git_discard(root: &Path, relative: &str) -> Result<String, String> {
    let repository = repository_root(root).ok_or("No Git repository detected.")?;
    let checked = check_diff_path(relative)?;
    run_git_write("checkout", &repository, &["checkout"], &[checked], 15)
}

pub fn git_commit(root: &Path, message: &str) -> Result<String, String> {
    let repository = repository_root(root).ok_or("No Git repository detected.")?;
    let msg = message.trim();
    if msg.is_empty() || msg.len() > 2000 {
        return Err("Enter a commit message between 1 and 2,000 characters.".into());
    }
    run_git_write("commit", &repository, &["commit", "-m", msg], &[], 20)
}

pub fn git_checkout(root: &Path, branch: &str, create: bool) -> Result<String, String> {
    let repository = repository_root(root).ok_or("No Git repository detected.")?;
    let branch = branch.trim();
    if branch.is_empty() || branch.len() > 160 {
        return Err("Enter a valid branch name.".into());
    }
    let checked = check_revision(branch)?;
    if create {
        run_git_write(
            "checkout",
            &repository,
            &["checkout", "-b", checked],
            &[],
            15,
        )
    } else {
        run_git_write("checkout", &repository, &["checkout", checked], &[], 15)
    }
}

pub fn git_pull(root: &Path) -> Result<String, String> {
    let repository = repository_root(root).ok_or("No Git repository detected.")?;
    run_git_write("pull", &repository, &["pull", "--ff-only"], &[], 45)
}

pub fn git_push(root: &Path) -> Result<String, String> {
    let repository = repository_root(root).ok_or("No Git repository detected.")?;
    run_git_write("push", &repository, &["push"], &[], 45)
}
