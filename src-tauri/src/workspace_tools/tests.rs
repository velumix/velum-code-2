use super::*;
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!("velum-tools-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&p).unwrap();
        Self(fs::canonicalize(p).unwrap())
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
#[test]
fn bounded_git_output_drains_the_entire_stream() {
    let mut input = std::io::Cursor::new(vec![b'x'; 64000]);
    let (output, truncated) = read_bounded(&mut input, 24000).unwrap();
    assert_eq!(output.len(), 24000);
    assert!(truncated);
    assert_eq!(input.position(), 64000);
}
fn git_available() -> bool {
    std::process::Command::new("git")
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}
fn git(repo: &Path, args: &[&str]) {
    // Per-command identity: never touch the developer's global Git config.
    let status = std::process::Command::new("git")
        .args([
            "-c",
            "user.email=velum-test@example.com",
            "-c",
            "user.name=Velum Test",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(repo)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .expect("git must run");
    assert!(status.success(), "git {args:?} failed");
}
fn git_repo() -> Option<Fixture> {
    if !git_available() {
        return None;
    }
    let fixture = Fixture::new();
    git(&fixture.0, &["init", "-b", "main"]);
    fs::write(fixture.0.join("note.txt"), "first\n").unwrap();
    git(&fixture.0, &["add", "note.txt"]);
    git(&fixture.0, &["commit", "-m", "initial"]);
    Some(fixture)
}
#[test]
fn git_reports_branches_status_and_diff() {
    let Some(repo) = git_repo() else {
        return;
    };
    git(&repo.0, &["checkout", "-b", "feature/work"]);
    fs::write(repo.0.join("note.txt"), "first\nsecond\n").unwrap();
    let branches = git_branches(&repo.0).unwrap();
    assert_eq!(branches["current"], "feature/work");
    let names: Vec<&str> = branches["branches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"main"));
    assert!(names.contains(&"feature/work"));
    let status = git_status(&repo.0).unwrap()["status"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(status.contains("## feature/work"), "{status}");
    assert!(status.contains("note.txt"), "{status}");
    let stat = git_diff(&repo.0, "", None).unwrap();
    assert_eq!(stat["base"], "HEAD");
    assert!(stat["diff"].as_str().unwrap().contains("note.txt"));
    let file = git_diff(&repo.0, "", Some("note.txt")).unwrap();
    let diff = file["diff"].as_str().unwrap().to_owned();
    assert!(diff.contains("+second"), "{diff}");
    assert!(!file["truncated"].as_bool().unwrap());
}
#[test]
fn git_diff_renders_untracked_files_as_new_file_additions() {
    let Some(repo) = git_repo() else {
        return;
    };
    fs::write(repo.0.join("fresh.txt"), "hello\nworld\n").unwrap();
    let file = git_diff(&repo.0, "", Some("fresh.txt")).unwrap();
    assert_eq!(file["untracked"], true);
    let diff = file["diff"].as_str().unwrap().to_owned();
    assert!(diff.contains("new file mode"), "{diff}");
    assert!(diff.contains("--- /dev/null"), "{diff}");
    assert!(diff.contains("+hello"), "{diff}");
    assert!(diff.contains("+world"), "{diff}");
    assert!(!file["truncated"].as_bool().unwrap());
    // A tracked file with no changes is unmodified, never a new file.
    let clean = git_diff(&repo.0, "", Some("note.txt")).unwrap();
    assert_eq!(clean["untracked"], false);
    assert!(clean["diff"].as_str().unwrap().trim().is_empty());
}
#[test]
fn git_diff_marks_untracked_binary_empty_and_large_files() {
    let Some(repo) = git_repo() else {
        return;
    };
    // Binary bytes stay out of the diff; Git's own phrasing is reused.
    fs::write(repo.0.join("blob.bin"), [0u8, 1, 2, 3]).unwrap();
    let blob = git_diff(&repo.0, "", Some("blob.bin")).unwrap();
    assert_eq!(blob["untracked"], true);
    let diff = blob["diff"].as_str().unwrap().to_owned();
    assert!(diff.contains("Binary files"), "{diff}");
    assert!(!diff.contains('\u{0}'), "{diff}");
    // Empty files still render as a new file with no added lines.
    fs::write(repo.0.join("empty.txt"), "").unwrap();
    let empty = git_diff(&repo.0, "", Some("empty.txt")).unwrap();
    assert_eq!(empty["untracked"], true);
    let diff = empty["diff"].as_str().unwrap().to_owned();
    assert!(diff.contains("new file mode"), "{diff}");
    assert!(!empty["truncated"].as_bool().unwrap());
    // Files beyond the cap are cut with `truncated` set.
    let big: String = (0..30000).map(|i| format!("line {i}\n")).collect();
    fs::write(repo.0.join("big.txt"), &big).unwrap();
    let large = git_diff(&repo.0, "", Some("big.txt")).unwrap();
    assert_eq!(large["untracked"], true);
    assert!(large["truncated"].as_bool().unwrap());
}
#[test]
fn git_diff_stat_links_renames_on_one_line() {
    let Some(repo) = git_repo() else {
        return;
    };
    git(&repo.0, &["mv", "note.txt", "renamed.txt"]);
    let stat = git_diff(&repo.0, "", None).unwrap();
    let diff = stat["diff"].as_str().unwrap().to_owned();
    assert!(diff.contains("=>"), "{diff}");
    assert!(diff.contains("renamed.txt"), "{diff}");
}
#[test]
fn git_diff_failure_names_the_cause() {
    let Some(repo) = git_repo() else {
        return;
    };
    let error = git_diff(&repo.0, "does-not-exist-zzz", Some("note.txt")).unwrap_err();
    assert!(error.contains("Git diff failed"), "{error}");
    assert!(error.contains("does-not-exist-zzz"), "{error}");
}
#[test]
fn git_outside_a_repository_reports_no_repo() {
    let fixture = Fixture::new();
    for result in [
        git_branches(&fixture.0),
        git_status(&fixture.0),
        git_diff(&fixture.0, "", None),
        git_log(&fixture.0, 20),
        git_sync(&fixture.0),
    ] {
        assert_eq!(result.unwrap_err(), "No Git repository detected.");
    }
}
#[test]
fn git_reports_log_newest_first_and_zero_sync_without_upstream() {
    let Some(repo) = git_repo() else {
        return;
    };
    fs::write(repo.0.join("second.txt"), "second\n").unwrap();
    git(&repo.0, &["add", "second.txt"]);
    git(&repo.0, &["commit", "-m", "second commit"]);
    let log = git_log(&repo.0, 20).unwrap();
    let commits = log["commits"].as_array().unwrap();
    assert_eq!(commits.len(), 2);
    assert_eq!(commits[0]["subject"], "second commit");
    assert_eq!(commits[1]["subject"], "initial");
    assert_eq!(commits[0]["author"], "Velum Test");
    assert!(!commits[0]["hash"].as_str().unwrap().is_empty());
    assert!(!commits[0]["short"].as_str().unwrap().is_empty());
    assert_eq!(log["global_config_changed"], false);
    let limited = git_log(&repo.0, 1).unwrap();
    assert_eq!(limited["commits"].as_array().unwrap().len(), 1);
    let sync = git_sync(&repo.0).unwrap();
    assert_eq!(sync["upstream"], "");
    assert_eq!(sync["ahead"], 0);
    assert_eq!(sync["behind"], 0);
}
#[test]
fn git_diff_rejects_traversal_metadata_and_option_like_revisions() {
    let Some(repo) = git_repo() else {
        return;
    };
    for bad in [
        "../outside",
        "C:\\outside",
        ".git/config",
        "note.txt:secret",
        "sub/../..",
    ] {
        assert!(git_diff(&repo.0, "", Some(bad)).is_err(), "{bad}");
    }
    for bad in ["-h", "--help", "HEAD;rm", "a b"] {
        assert!(git_diff(&repo.0, bad, None).is_err(), "{bad}");
    }
}
#[test]
fn incomplete_hash_reports_the_actual_argument_length_without_removal() {
    let f = Fixture::new();
    fs::write(f.0.join("probe.txt"), "probe v2").unwrap();
    let hash = inspect(&f.0, "probe.txt").unwrap()["sha256"]
        .as_str()
        .unwrap()
        .to_owned();
    for short in [&hash[..41], &hash[..8], ""] {
        let error = delete(&f.0, "probe.txt", short).unwrap_err();
        assert!(error.contains("all 64 hexadecimal characters"));
        assert!(error.contains(&format!("received {} characters", short.len())));
        assert!(f.0.join("probe.txt").is_file());
    }
    assert!(delete(&f.0, "probe.txt", &"z".repeat(64)).is_err());
    assert!(f.0.join("probe.txt").is_file());
    assert!(delete(&f.0, "probe.txt", &hash.to_ascii_uppercase()).is_ok());
    assert!(!f.0.join("probe.txt").exists());
}
#[test]
fn removal_is_hash_guarded_and_confined() {
    let f = Fixture::new();
    fs::write(f.0.join("draft.txt"), "a").unwrap();
    let hash = inspect(&f.0, "draft.txt").unwrap()["sha256"]
        .as_str()
        .unwrap()
        .to_owned();
    fs::write(f.0.join("draft.txt"), "b").unwrap();
    assert!(delete(&f.0, "draft.txt", &hash).is_err());
    for path in [
        "../outside",
        "C:\\outside",
        ".git/config",
        "draft.txt:secret",
    ] {
        assert!(resolve(&f.0, path).is_err(), "{path}");
    }
    assert!(delete(&f.0, ".", &hash).is_err());
    let hash = inspect(&f.0, "draft.txt").unwrap()["sha256"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(delete(&f.0, "draft.txt", &hash).is_ok());
    assert!(!f.0.join("draft.txt").exists());
}
#[cfg(windows)]
#[test]
fn real_source_on_onedrive_is_a_regular_file() {
    let root = fs::canonicalize(env!("CARGO_MANIFEST_DIR")).unwrap();
    let source = root.join("src/lib.rs");
    assert!(!linked(&fs::symlink_metadata(&source).unwrap()));
    assert!(inspect(&root, "src/lib.rs").unwrap()["sha256"].is_string());
}
#[cfg(windows)]
#[test]
fn junctions_cannot_redirect_search_or_deletion() {
    use std::os::windows::process::CommandExt;
    let root = Fixture::new();
    let outside = Fixture::new();
    fs::write(outside.0.join("keep.txt"), "keep outside").unwrap();
    let link = root.0.join("redirect");
    let result = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(&outside.0)
        .creation_flags(0x08000000)
        .output()
        .unwrap();
    assert!(result.status.success());
    assert!(linked(&fs::symlink_metadata(&link).unwrap()));
    assert!(inspect(&root.0, "redirect/keep.txt").is_err());
    let mut search = Search::new(&root.0, ".", "keep", "text", false, false).unwrap();
    assert!(search.page(10)["matches"].as_array().unwrap().is_empty());
    assert!(outside.0.join("keep.txt").exists());
}
#[test]
fn large_trees_have_continuation_without_generated_noise() {
    let f = Fixture::new();
    fs::create_dir(f.0.join("node_modules")).unwrap();
    fs::create_dir(f.0.join(".preview")).unwrap();
    fs::write(f.0.join("node_modules/noise"), "needle").unwrap();
    fs::write(f.0.join(".preview/noise"), "needle").unwrap();
    for n in 0..110 {
        fs::write(f.0.join(format!("source-{n}.txt")), "needle\nneedle\n").unwrap();
    }
    let mut search = Search::new(&f.0, ".", "needle", "text", false, false).unwrap();
    let mut count = 0;
    for _ in 0..100 {
        let page = search.page(7);
        count += page["matches"].as_array().unwrap().len();
        if page["more"] == false {
            break;
        }
    }
    assert_eq!(count, 220);
    assert_eq!(search.skipped, 2);
    assert!(Search::new(&f.0, ".", "needle", "text", false, true).is_err());
    assert_eq!(
        Search::new(&f.0, ".preview", "needle", "text", false, true)
            .unwrap()
            .page(5)["matches"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn large_lockfile_does_not_starve_matches_on_first_page() {
    let f = Fixture::new();
    let filler = "version = \"0.1.0\"\n".repeat(5_000);
    fs::write(f.0.join("00-Cargo.lock"), filler).unwrap();
    fs::write(f.0.join("zz-target.rs"), "fn ensure_catalog() {}\n").unwrap();
    let mut search = Search::new(&f.0, ".", "ensure_catalog", "text", false, false).unwrap();
    let page = search.page(20);
    let matches = page["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0]["path"], "zz-target.rs");
}
