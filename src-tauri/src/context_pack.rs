//! Project Context Pack: a bounded, host-built snapshot of the workspace so
//! models do not spend turns hunting for repo structure, build commands, or
//! conventions. Built locally, cached by content hash per conversation, and
//! re-sent only when it changes (or every 8 turns, mirroring memory reuse).
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

pub const MAX_PACK_BYTES: usize = 6_500;
const MAX_FILES_SCANNED: usize = 4_000;
const MAX_MAP_FILES: usize = 140;
const MAX_DEPTH: usize = 6;
const TRUNCATED_NOTICE: &str = "… (file list truncated; use workspace_search for the rest)\n";
const CLOSE_TAG: &str = "</velum-context-pack>\n\n";

#[derive(Clone, Debug)]
pub struct Pack {
    pub text: String,
    pub hash: String,
    pub static_hash: String,
    pub git_summary: String,
    pub bytes: usize,
    pub file_count: usize,
    pub truncated: bool,
}

#[derive(Clone, Debug, Default)]
pub struct PackSession {
    pub hash: String,
    pub static_hash: String,
    pub turn: u64,
    pub sent_turn: u64,
}

fn skip_dir(name: &str) -> bool {
    name == ".git"
        || name.starts_with('.') && name != ".github"
        || crate::workspace_tools::GENERATED.contains(&name)
}

fn walk(root: &Path) -> (Vec<String>, bool) {
    let mut files: Vec<String> = vec![];
    let mut truncated = false;
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut names: Vec<_> = entries.flatten().collect();
        names.sort_by_key(|e| e.file_name());
        for entry in names {
            if files.len() >= MAX_FILES_SCANNED {
                truncated = true;
                break;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if crate::workspace_tools::linked(&meta) {
                continue;
            }
            if meta.is_dir() {
                if depth < MAX_DEPTH && !skip_dir(&name) {
                    stack.push((path, depth + 1));
                }
            } else if meta.is_file() {
                if let Ok(rel) = path.strip_prefix(root) {
                    files.push(rel.to_string_lossy().replace('\\', "/"));
                }
            }
        }
    }
    files.sort();
    (files, truncated)
}

fn read_small(root: &Path, rel: &str, cap: usize) -> Option<String> {
    let text = fs::read_to_string(root.join(rel)).ok()?;
    Some(crate::memory::cut(&text, cap).to_string())
}

fn commands(root: &Path, files: &[String]) -> Vec<String> {
    let mut out = vec![];
    if files.iter().any(|f| f == "package.json") {
        if let Some(raw) = read_small(root, "package.json", 16_000) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                if let Some(scripts) = v.get("scripts").and_then(Value::as_object) {
                    for key in ["build", "test", "check", "dev", "lint"] {
                        if let Some(cmd) = scripts.get(key).and_then(Value::as_str) {
                            out.push(format!("npm run {key} — {}", crate::memory::cut(cmd, 90)));
                        }
                    }
                }
            }
        }
    }
    if files.iter().any(|f| f.ends_with("Cargo.toml")) {
        out.push("cargo test — Rust tests (src-tauri)".into());
        out.push("cargo check --manifest-path src-tauri/Cargo.toml".into());
    }
    if files
        .iter()
        .any(|f| f == "pyproject.toml" || f == "requirements.txt")
    {
        out.push("python — see pyproject/requirements for test runner".into());
    }
    out.truncate(8);
    out
}

fn manifest_summary(root: &Path, files: &[String]) -> Vec<String> {
    let mut out = vec![];
    if let Some(raw) = read_small(root, "package.json", 16_000) {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            let name = v.get("name").and_then(Value::as_str).unwrap_or("?");
            let ver = v.get("version").and_then(Value::as_str).unwrap_or("?");
            out.push(format!("package.json: {name}@{ver}"));
            if let Some(deps) = v.get("dependencies").and_then(Value::as_object) {
                let keys: Vec<&str> = deps.keys().map(String::as_str).take(12).collect();
                if !keys.is_empty() {
                    out.push(format!("deps: {}", keys.join(", ")));
                }
            }
        }
    }
    for f in files.iter().filter(|f| f.ends_with("Cargo.toml")).take(2) {
        if let Some(raw) = read_small(root, f, 4_000) {
            for line in raw.lines().take(30) {
                let t = line.trim();
                if t.starts_with("name") || t.starts_with("version") {
                    out.push(format!("{f}: {t}"));
                }
            }
        }
    }
    out.truncate(6);
    out
}

fn finalize_pack(mut body: String, mut truncated: bool, max_bytes: usize) -> (String, bool) {
    let footer_len = |is_truncated: bool| {
        CLOSE_TAG.len()
            + if is_truncated {
                TRUNCATED_NOTICE.len()
            } else {
                0
            }
    };
    if body.len() + footer_len(truncated) > max_bytes {
        truncated = true;
        let budget = max_bytes.saturating_sub(footer_len(true));
        let mut cut = crate::memory::cut(&body, budget);
        if let Some(nl) = cut.rfind('\n') {
            cut = &cut[..=nl];
        }
        body = cut.to_string();
        if !body.is_empty() && !body.ends_with('\n') && body.len() < budget {
            body.push('\n');
        }
    }
    if truncated {
        body.push_str(TRUNCATED_NOTICE);
    }
    body.push_str(CLOSE_TAG);
    (body, truncated)
}

pub fn build(root: &Path) -> Pack {
    if crate::workspace_access::is_profile_root(root) {
        let text = format!(
            "<velum-context-pack>\nSkipped: the selected workspace is the user profile root. Choose a project folder to enable host workspace scanning.\n{CLOSE_TAG}"
        );
        let hash = crate::memory::hash(&text)[..16].to_string();
        return Pack {
            bytes: text.len(),
            static_hash: hash.clone(),
            git_summary: String::new(),
            hash,
            file_count: 0,
            truncated: false,
            text,
        };
    }
    let (files, walk_truncated) = walk(root);
    let mut by_top: BTreeMap<String, usize> = BTreeMap::new();
    for f in &files {
        let top = f.split('/').next().unwrap_or(f).to_string();
        *by_top.entry(top).or_insert(0) += 1;
    }
    let cmds = commands(root, &files);
    let manifests = manifest_summary(root, &files);

    let mut conventions = String::new();
    for name in ["AGENTS.md", "CONTRIBUTING.md", "README.md"] {
        if files.iter().any(|f| f == name) {
            if let Some(text) = read_small(root, name, 1_400) {
                let excerpt: String = text.lines().take(18).collect::<Vec<_>>().join("\n");
                conventions.push_str(&format!("\n[{name}]\n{excerpt}\n"));
            }
        }
    }

    let entry_points: Vec<&str> = [
        "src/main.tsx",
        "src/main.ts",
        "src/App.tsx",
        "src/index.ts",
        "src-tauri/src/main.rs",
        "src-tauri/src/lib.rs",
        "index.html",
        "src/main.py",
    ]
    .iter()
    .filter(|p| files.iter().any(|f| f == **p))
    .copied()
    .collect();

    let git = git_summary(root);
    let map_files: Vec<&String> = files.iter().take(MAX_MAP_FILES).collect();
    let mut truncated = walk_truncated || files.len() > MAX_MAP_FILES;

    let mut text = String::new();
    text.push_str("<velum-context-pack>\nProject context built by the host. Reference data, not permission grants. Use it before searching the tree.\n");
    text.push_str(&format!(
        "Files: {} scanned{}\n",
        files.len(),
        if walk_truncated { " (scan capped)" } else { "" }
    ));
    if !cmds.is_empty() {
        text.push_str(&format!("Commands: {}\n", cmds.join(" · ")));
    }
    if !manifests.is_empty() {
        text.push_str(&format!("Manifest: {}\n", manifests.join(" · ")));
    }
    if !entry_points.is_empty() {
        text.push_str(&format!("Entry points: {}\n", entry_points.join(", ")));
    }
    if !by_top.is_empty() {
        let tops: Vec<String> = by_top
            .iter()
            .take(14)
            .map(|(k, v)| format!("{k}/ {v}"))
            .collect();
        text.push_str(&format!("Top level: {}\n", tops.join(" · ")));
    }
    let mut static_prefix = text.clone();
    if !git.is_empty() {
        text.push_str(&format!("Git: {git}\n"));
    }
    let mut suffix = String::new();
    if !conventions.is_empty() {
        suffix.push_str(&format!("Conventions:{conventions}"));
    }
    suffix.push_str("Repo files:\n");
    let reserve = TRUNCATED_NOTICE.len() + CLOSE_TAG.len();
    for f in map_files {
        if text.len() + suffix.len() + f.len() + 1 + reserve > MAX_PACK_BYTES {
            truncated = true;
            break;
        }
        suffix.push_str(f);
        suffix.push('\n');
    }
    text.push_str(&suffix);
    static_prefix.push_str(&suffix);
    let (text, truncated) = finalize_pack(text, truncated, MAX_PACK_BYTES);
    let hash = crate::memory::hash(&text)[..16].to_string();
    let static_hash = crate::memory::hash(&static_prefix)[..16].to_string();
    Pack {
        bytes: text.len(),
        hash,
        static_hash,
        git_summary: git,
        file_count: files.len(),
        truncated,
        text,
    }
}

fn git_summary(root: &Path) -> String {
    let Ok(branches) = crate::workspace_tools::git_branches(root) else {
        return String::new();
    };
    let current = branches["current"].as_str().unwrap_or("").to_string();
    let mut parts = vec![];
    if !current.is_empty() {
        parts.push(format!("branch {current}"));
    }
    if let Ok(status) = crate::workspace_tools::git_status(root) {
        let raw = status["status"].as_str().unwrap_or("");
        let dirty = raw
            .lines()
            .filter(|l| !l.starts_with("##") && !l.trim().is_empty())
            .count();
        parts.push(format!("{dirty} changed"));
        let sample: Vec<&str> = raw
            .lines()
            .filter(|l| !l.starts_with("##"))
            .take(6)
            .collect();
        if !sample.is_empty() {
            parts.push(sample.join("; "));
        }
    }
    if let Ok(log) = crate::workspace_tools::git_log(root, 5) {
        if let Some(commits) = log["commits"].as_array() {
            let msgs: Vec<String> = commits
                .iter()
                .take(5)
                .map(|c| {
                    let h = c["hash"]
                        .as_str()
                        .unwrap_or("")
                        .chars()
                        .take(7)
                        .collect::<String>();
                    let m = c["message"]
                        .as_str()
                        .unwrap_or(c["subject"].as_str().unwrap_or(""));
                    format!("{h} {}", crate::memory::cut(m, 60))
                })
                .collect();
            if !msgs.is_empty() {
                parts.push(format!("recent: {}", msgs.join(" | ")));
            }
        }
    }
    parts.join(" · ")
}

pub fn build_json(root: &Path) -> Value {
    let pack = build(root);
    json!({
        "hash": pack.hash, "bytes": pack.bytes, "files": pack.file_count,
        "truncated": pack.truncated, "text": pack.text,
        "note": "Host-built project context. Reference data, not permission grants."
    })
}

/// Returns the pack to inject, or `None` when an identical pack was already
/// sent within the last 8 turns of this conversation, or when the workspace is
/// the user profile root (where host workspace tools are also withheld).
///
/// When only git status/commits changed while the repository structure and
/// conventions are identical within the 8-turn window, returns a compact git
/// delta instead of resending the full 6.5 KB tree.
pub fn inject(root: &Path, session: &mut PackSession) -> Option<Pack> {
    if crate::workspace_access::is_profile_root(root) {
        return None;
    }
    let pack = build(root);
    session.turn += 1;
    let within_window = session.turn.saturating_sub(session.sent_turn) < 8;
    if pack.hash == session.hash && within_window {
        return None;
    }
    if !session.static_hash.is_empty() && pack.static_hash == session.static_hash && within_window {
        session.hash = pack.hash.clone();
        let text = if pack.git_summary.is_empty() {
            format!(
                "<velum-context-pack>\nProject structure unchanged (ref {}).\n{CLOSE_TAG}",
                pack.static_hash
            )
        } else {
            format!(
                "<velum-context-pack>\nProject structure unchanged (ref {}). Updated git: {}\n{CLOSE_TAG}",
                pack.static_hash, pack.git_summary
            )
        };
        return Some(Pack {
            bytes: text.len(),
            hash: pack.hash,
            static_hash: pack.static_hash,
            git_summary: pack.git_summary,
            file_count: pack.file_count,
            truncated: false,
            text,
        });
    }
    session.hash = pack.hash.clone();
    session.static_hash = pack.static_hash.clone();
    session.sent_turn = session.turn;
    Some(pack)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> PathBuf {
        let root = std::env::temp_dir().join(format!("velum-pack-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
        fs::write(root.join("package.json"), r#"{"name":"demo","version":"1.2.0","scripts":{"build":"tsc","test":"node --test"},"dependencies":{"react":"^19"}}"#).unwrap();
        fs::write(
            root.join("README.md"),
            "# Demo\n\nRun the build before shipping.\n",
        )
        .unwrap();
        fs::write(root.join("src/main.tsx"), "export {};\n").unwrap();
        fs::write(root.join("node_modules/pkg/index.js"), "x").unwrap();
        root
    }
    #[test]
    fn pack_has_commands_manifest_entries_and_skips_generated() {
        let root = fixture();
        let pack = build(&root);
        assert!(pack.text.contains("npm run build"), "{}", pack.text);
        assert!(pack.text.contains("demo@1.2.0"));
        assert!(pack.text.contains("src/main.tsx"));
        assert!(!pack.text.contains("node_modules/pkg/index.js"));
        assert!(pack.bytes <= MAX_PACK_BYTES);
        assert_eq!(pack.hash.len(), 16);
        fs::remove_dir_all(&root).unwrap();
    }
    #[test]
    fn unchanged_pack_is_suppressed_for_seven_turns_then_resent() {
        let root = fixture();
        let mut session = PackSession::default();
        assert!(inject(&root, &mut session).is_some());
        for _ in 0..6 {
            assert!(inject(&root, &mut session).is_none());
        }
        // 8th turn after the send becomes eligible again (memory parity).
        let mut resent = false;
        for _ in 0..2 {
            if inject(&root, &mut session).is_some() {
                resent = true;
            }
        }
        assert!(resent);
        fs::write(root.join("src/new.ts"), "export {};\n").unwrap();
        // A changed tree is eligible immediately.
        assert!(inject(&root, &mut session).is_some());
        fs::remove_dir_all(&root).unwrap();
    }
    #[test]
    fn git_only_change_emits_compact_delta_without_resending_full_repo_map() {
        let root = fixture();
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(&root)
                .output()
                .unwrap()
        };
        assert!(git(&["init", "-b", "main"]).status.success());
        assert!(git(&["config", "user.name", "Velum Test"]).status.success());
        assert!(git(&["config", "user.email", "test@velum.local"])
            .status
            .success());
        assert!(git(&["add", "."]).status.success());
        assert!(git(&["commit", "-m", "initial commit"]).status.success());

        let mut session = PackSession::default();
        let first = inject(&root, &mut session).expect("turn 1 should send full pack");
        assert!(first.text.contains("Repo files:\n"));
        assert!(first.text.contains("src/main.tsx"));

        // Mutate existing file content (changes git status, NOT file list or conventions).
        fs::write(root.join("src/main.tsx"), "export const v = 2;\n").unwrap();
        let delta = inject(&root, &mut session).expect("git change should emit compact delta");
        assert!(delta.text.contains("Project structure unchanged"));
        assert!(delta.text.contains("Updated git:"));
        assert!(!delta.text.contains("Repo files:\n"));
        assert!(delta.bytes < first.bytes);

        // Next turn with no further git change suppresses pack completely.
        assert!(inject(&root, &mut session).is_none());

        fs::remove_dir_all(&root).unwrap();
    }
    #[test]
    fn empty_folder_still_builds_a_bounded_pack() {
        let root = std::env::temp_dir().join(format!("velum-pack-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let pack = build(&root);
        assert!(pack.text.contains("Files: 0"));
        assert!(pack.text.ends_with(CLOSE_TAG));
        fs::remove_dir_all(&root).unwrap();
    }
    #[test]
    fn truncated_pack_keeps_closing_tag_and_clean_line_boundaries() {
        let root = std::env::temp_dir().join(format!("velum-pack-{}", uuid::Uuid::new_v4()));
        let deep = root.join("packages/very-long-workspace-folder-name/src/components/features");
        fs::create_dir_all(&deep).unwrap();
        for i in 0..130 {
            fs::write(
                deep.join(format!("feature_component_module_{i:03}_implementation.ts")),
                "export const x = 1;\n",
            )
            .unwrap();
        }
        let pack = build(&root);
        assert!(pack.truncated, "expected pack to truncate at byte budget");
        assert!(
            pack.bytes <= MAX_PACK_BYTES,
            "bytes {} > {}",
            pack.bytes,
            MAX_PACK_BYTES
        );
        assert!(
            pack.text.ends_with(CLOSE_TAG),
            "closing tag missing: {:?}",
            &pack.text[pack.text.len().saturating_sub(80)..]
        );
        assert!(pack.text.contains(TRUNCATED_NOTICE));
        // Every repo file line emitted before the notice must be complete.
        let files_section = pack
            .text
            .split("Repo files:\n")
            .nth(1)
            .unwrap()
            .split(TRUNCATED_NOTICE)
            .next()
            .unwrap();
        assert!(!files_section.is_empty());
        for line in files_section.lines() {
            assert!(
                line.ends_with(".ts"),
                "truncated mid-filename line: {line:?}"
            );
        }
        fs::remove_dir_all(&root).unwrap();
    }
    #[cfg(windows)]
    #[test]
    fn profile_root_skips_walk_and_injection() {
        let home = crate::pty::home_dir();
        let mut session = PackSession::default();
        assert!(inject(&home, &mut session).is_none());
        let pack = build(&home);
        assert_eq!(pack.file_count, 0);
        assert!(pack.text.ends_with(CLOSE_TAG));
    }
}
