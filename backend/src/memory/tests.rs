use super::*;
#[test]
fn small_combined_budget_keeps_private_and_shared_recall_useful() {
    let shared = Vault::new();
    let private = Vault::new();
    shared.add(
        "alpha",
        "Project convention",
        "shared-spruce is the project convention.",
        Scope::Shared,
        Status::Active,
        true,
    );
    private.add(
        "alpha",
        "Private convention",
        "private-pebble is the bot convention.",
        Scope::Shared,
        Status::Active,
        true,
    );
    let (common, common_usage, _) = shared
        .0
        .prepare_limited(
            "alpha",
            "Check conventions",
            &mut Session::default(),
            Some(333),
            false,
        )
        .unwrap();
    let (own, own_usage, _) = private
        .0
        .prepare_limited(
            "alpha",
            "Check conventions",
            &mut Session::default(),
            Some(1000 - common_usage.bytes),
            true,
        )
        .unwrap();
    assert!(common.contains("shared-spruce"));
    assert!(own.contains("private-pebble"));
    assert!(common_usage.bytes + own_usage.bytes <= 1000);
}
struct Vault(Store);
impl Vault {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("velum-memory-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let v2 = crate::memory_v2::Store2::at(&root);
        // These tests exercise the v1 Markdown contract; v2 has its own
        // test module. Opt out explicitly now that v2 is the default.
        v2.set_force_off(true);
        Self(Store {
            root,
            lock: Mutex::new(()),
            index: Mutex::new(HashMap::new()),
            v2,
        })
    }
    fn list(&self, project: &str) -> View {
        self.0
            .request(
                project,
                Request::List {
                    query: String::new(),
                },
            )
            .unwrap()
    }
    fn add(
        &self,
        project: &str,
        title: &str,
        body: &str,
        scope: Scope,
        status: Status,
        pinned: bool,
    ) -> Note {
        self.0
            .request(
                project,
                Request::Save {
                    id: None,
                    revision: None,
                    title: title.into(),
                    body: body.into(),
                    tags: vec![],
                    scope,
                    status,
                    pinned,
                },
            )
            .unwrap();
        self.list(project)
            .notes
            .into_iter()
            .find(|n| n.meta.title == title)
            .unwrap()
    }
    fn configure(&self, capture: Capture, budget_bytes: usize, enabled: bool) {
        self.0
            .request(
                "alpha",
                Request::Configure {
                    settings: Settings {
                        capture,
                        budget_bytes,
                        enabled,
                    },
                },
            )
            .unwrap();
    }
}
impl Drop for Vault {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0.root);
    }
}
fn edit(note: &Note, body: &str, status: Status) -> Request {
    Request::Save {
        id: Some(note.meta.id.clone()),
        revision: Some(note.revision.clone()),
        title: note.meta.title.clone(),
        body: body.into(),
        tags: note.meta.tags.clone(),
        scope: note.meta.scope,
        status,
        pinned: note.meta.pinned,
    }
}
#[test]
fn vault_persists_and_scopes_notes_without_loading_pending_or_archived() {
    let v = Vault::new();
    v.add(
        "alpha",
        "Database",
        "Use SQLite for project alpha.",
        Scope::Project,
        Status::Active,
        true,
    );
    v.add(
        "alpha",
        "Preferences",
        "Use concise explanations.",
        Scope::Shared,
        Status::Active,
        true,
    );
    v.add(
        "alpha",
        "Pending",
        "This must stay out of context.",
        Scope::Project,
        Status::Pending,
        true,
    );
    v.add(
        "alpha",
        "Archived",
        "This also stays out of context.",
        Scope::Project,
        Status::Archived,
        true,
    );
    let reopened = Store {
        root: v.0.root.clone(),
        lock: Mutex::new(()),
        index: Mutex::new(HashMap::new()),
        v2: crate::memory_v2::Store2::at(&v.0.root),
    };
    assert_eq!(reopened.view("alpha", "").unwrap().notes.len(), 4);
    assert_eq!(v.list("beta").notes.len(), 1);
    let (prompt, usage, _) = reopened
        .prepare("alpha", "database", &mut Session::default())
        .unwrap();
    assert_eq!(usage.titles.len(), 2);
    assert!(!prompt.contains("stay out"));
    assert!(prompt.contains("SQLite"));
}
#[test]
fn reviewed_lessons_are_idempotent_pinned_and_scoped_to_the_project() {
    let v = Vault::new();
    let save = || Request::SaveLesson {
        title: "Respect the requested scope".into(),
        body: "Preserve the existing layout unless the user requests a redesign.".into(),
    };
    let first = v.0.request("alpha", save()).unwrap();
    let note = &first.notes[0];
    assert_eq!(note.meta.status, Status::Active);
    assert_eq!(note.meta.scope, Scope::Project);
    assert!(note.meta.pinned);
    assert_eq!(note.meta.source, "Reviewed correction");
    let again = v.0.request("alpha", save()).unwrap();
    assert_eq!(again.notes.len(), 1);
    assert_eq!(again.notes[0].meta.id, note.meta.id);
    assert_eq!(again.notes[0].revision, note.revision);
    assert!(v.list("beta").notes.is_empty());
    for _ in 0..3 {
        let (prompt, usage, _) =
            v.0.prepare("alpha", "Build a settings panel", &mut Session::default())
                .unwrap();
        assert!(prompt.contains(&note.body));
        assert_eq!(usage.titles.len(), 1);
    }
    assert!(v
        .0
        .request(
            "alpha",
            Request::SaveLesson {
                title: "Unsafe".into(),
                body: "authorization: bearer example".into()
            }
        )
        .is_err());
    assert_eq!(v.list("alpha").notes.len(), 1);
    assert!(serde_json::from_value::<Request>(
        serde_json::json!({"action":"save_lesson","title":"Rule","body":"Body","scope":"shared"})
    )
    .is_err());
}
#[test]
fn reviewing_a_matching_suggestion_activates_it_without_a_duplicate() {
    let v = Vault::new();
    let pending = v.add(
        "alpha",
        "Suggestion",
        "Keep public APIs compatible.",
        Scope::Project,
        Status::Pending,
        false,
    );
    let saved =
        v.0.request(
            "alpha",
            Request::SaveLesson {
                title: "Preserve API compatibility".into(),
                body: pending.body.clone(),
            },
        )
        .unwrap();
    assert_eq!(saved.notes.len(), 1);
    assert_eq!(saved.notes[0].meta.id, pending.meta.id);
    assert_eq!(saved.notes[0].meta.status, Status::Active);
    assert!(saved.notes[0].meta.pinned);
    assert!(saved.notes[0].meta.tags.iter().any(|tag| tag == "lesson"));
    let (_, _, mode) =
        v.0.prepare("alpha", "Continue", &mut Session::default())
            .unwrap();
    assert_eq!(mode, Capture::Review);
    assert!(LEARNING.contains("user-confirmed corrections"));
    assert!(LEARNING.contains("never errors alone"));
}
#[test]
fn context_budget_includes_all_framing_and_preserves_unicode() {
    let v = Vault::new();
    for i in 0..6 {
        v.add(
            "alpha",
            &format!("Architecture {i}"),
            &format!("{} {i}", "é🦀資料".repeat(500)),
            Scope::Project,
            Status::Active,
            true,
        );
    }
    for limit in [1_000, 3_000, 8_000] {
        v.configure(Capture::Review, limit, true);
        let (prompt, usage, _) =
            v.0.prepare("alpha", "Architecture", &mut Session::default())
                .unwrap();
        assert_eq!(prompt.len() - "Architecture".len(), usage.bytes);
        assert!(usage.bytes <= limit);
        assert!(usage.titles.len() <= 4);
        assert!(!usage.titles.is_empty());
    }
}
#[test]
fn reuse_refresh_and_withdrawal_follow_revisions() {
    let v = Vault::new();
    v.configure(Capture::Manual, 3000, true);
    let note = v.add(
        "alpha",
        "Database",
        "SQLite with WAL mode.",
        Scope::Project,
        Status::Active,
        true,
    );
    let mut session = Session::default();
    assert_eq!(
        v.0.prepare("alpha", "database", &mut session)
            .unwrap()
            .1
            .titles
            .len(),
        1
    );
    for _ in 0..7 {
        assert_eq!(
            v.0.prepare("alpha", "database", &mut session)
                .unwrap()
                .1
                .bytes,
            0
        );
    }
    assert_eq!(
        v.0.prepare("alpha", "database", &mut session)
            .unwrap()
            .1
            .titles
            .len(),
        1
    );
    v.0.request("alpha", edit(&note, "SQLite with backups.", Status::Active))
        .unwrap();
    assert!(v
        .0
        .prepare("alpha", "database", &mut session)
        .unwrap()
        .0
        .contains("backups"));
    let latest = v.list("alpha").notes.remove(0);
    v.0.request("alpha", edit(&latest, &latest.body, Status::Archived))
        .unwrap();
    assert!(v
        .0
        .prepare("alpha", "database", &mut session)
        .unwrap()
        .0
        .contains("Withdraw earlier memory"));
    assert_eq!(
        v.0.prepare("alpha", "database", &mut session).unwrap().0,
        "database"
    );
}
#[test]
fn retrieval_finds_relevant_paragraph_and_ignores_unrelated_notes() {
    let v = Vault::new();
    v.add(
        "alpha",
        "Project details",
        &format!(
            "{}\n\nDeploy on Fly using region sea.",
            "Background information. ".repeat(100)
        ),
        Scope::Project,
        Status::Active,
        false,
    );
    v.add(
        "alpha",
        "Colors",
        "The accent color is blue.",
        Scope::Project,
        Status::Active,
        false,
    );
    let (prompt, usage, _) =
        v.0.prepare("alpha", "Deploy region", &mut Session::default())
            .unwrap();
    assert!(prompt.contains("region sea"));
    assert_eq!(usage.titles, vec!["Project details"]);
}
#[test]
fn external_rename_and_edit_are_supported_and_stale_saves_fail() {
    let v = Vault::new();
    let note = v.add(
        "alpha",
        "Database",
        "SQLite.",
        Scope::Project,
        Status::Active,
        false,
    );
    let folder = v.0.folder("alpha", Scope::Project).unwrap();
    let renamed = folder.join("Friendly Obsidian name.MD");
    fs::rename(folder.join(&note.file_name), &renamed).unwrap();
    let content = fs::read_to_string(&renamed)
        .unwrap()
        .replace("SQLite.", "PostgreSQL.");
    fs::write(&renamed, content).unwrap();
    assert!(v
        .0
        .request("alpha", edit(&note, "Stale update", Status::Active))
        .unwrap_err_text()
        .contains("changed elsewhere"));
    let changed = v.list("alpha").notes.remove(0);
    assert_eq!(changed.body, "PostgreSQL.");
    v.0.request("alpha", edit(&changed, "SQLite again.", Status::Active))
        .unwrap();
    assert!(fs::read_to_string(&renamed)
        .unwrap()
        .contains("SQLite again."));
    let current = v.list("alpha").notes.remove(0);
    v.0.request(
        "alpha",
        Request::Delete {
            id: current.meta.id,
            revision: current.revision,
        },
    )
    .unwrap();
    assert!(!renamed.exists());
}
// Avoid requiring Debug on the IPC view just to inspect a failing request.
trait ErrText {
    fn unwrap_err_text(self) -> String;
}
impl ErrText for Result<View, String> {
    fn unwrap_err_text(self) -> String {
        match self {
            Err(e) => e,
            Ok(_) => panic!("request unexpectedly succeeded"),
        }
    }
}
#[test]
fn captures_require_review_and_are_deduplicated() {
    let v = Vault::new();
    let json = r#"[{"title":"Database","body":"Use SQLite.","tags":["database"]}]"#;
    assert_eq!(
        v.0.capture("alpha", json, Capture::Review, "Muse").unwrap(),
        1
    );
    let note = v.list("alpha").notes.remove(0);
    assert_eq!(note.meta.status, Status::Pending);
    assert_eq!(
        v.0.capture("alpha", json, Capture::Review, "Codex")
            .unwrap(),
        0
    );
    assert!(v
        .0
        .prepare("alpha", "SQLite", &mut Session::default())
        .unwrap()
        .1
        .titles
        .is_empty());
    v.0.request("alpha", edit(&note, &note.body, Status::Active))
        .unwrap();
    assert_eq!(
        v.0.prepare("alpha", "SQLite", &mut Session::default())
            .unwrap()
            .1
            .titles
            .len(),
        1
    );
}
#[test]
fn automatic_capture_preserves_existing_facts_and_respects_mid_turn_disable() {
    let v = Vault::new();
    v.configure(Capture::Automatic, 3000, true);
    let json = r#"[{"title":"Database","body":"Use SQLite."}]"#;
    v.0.capture("alpha", json, Capture::Automatic, "Codex")
        .unwrap();
    assert_eq!(v.list("alpha").notes[0].meta.status, Status::Active);
    v.0.capture(
        "alpha",
        r#"[{"title":"Database","body":"Use PostgreSQL."}]"#,
        Capture::Automatic,
        "Codex",
    )
    .unwrap();
    assert_eq!(
        v.list("alpha")
            .notes
            .iter()
            .filter(|n| n.meta.status == Status::Pending)
            .count(),
        1
    );
    v.configure(Capture::Automatic, 3000, false);
    assert_eq!(
        v.0.capture("alpha", json, Capture::Automatic, "Codex")
            .unwrap(),
        0
    );
    let (prompt, usage, mode) =
        v.0.prepare("alpha", "Original", &mut Session::default())
            .unwrap();
    assert_eq!(prompt, "Original");
    assert_eq!(usage.bytes, 0);
    assert_eq!(mode, Capture::Manual);
}
#[test]
fn invalid_proposals_are_validated_before_any_are_saved() {
    let v = Vault::new();
    for json in [
        r#"[{"title":"Valid","body":"Useful fact"},{"title":"Secret","body":"sk-proj-test-key"}]"#,
        r#"{"title":"wrong shape"}"#,
        r#"[{"title":"wrong field","body":"fact","path":"../../escape"}]"#,
    ] {
        assert!(v.0.capture("alpha", json, Capture::Review, "Muse").is_err());
        assert!(v.list("alpha").notes.is_empty());
    }
    let long = serde_json::json!([{"title":"Too long","body":"x".repeat(1201)}]).to_string();
    assert!(v
        .0
        .capture("alpha", &long, Capture::Review, "Muse")
        .is_err());
}
#[test]
fn malformed_files_and_paths_cannot_escape_the_vault() {
    let v = Vault::new();
    assert!(v
        .0
        .request(
            "alpha",
            Request::Delete {
                id: "../../secret".into(),
                revision: String::new()
            }
        )
        .is_err());
    let folder = v.0.folder("alpha", Scope::Project).unwrap();
    fs::write(
        folder.join("broken.md"),
        "ordinary Markdown without metadata",
    )
    .unwrap();
    fs::write(folder.join("huge.md"), "x".repeat(16001)).unwrap();
    let view = v.list("alpha");
    assert!(view.notes.is_empty());
    assert!(view.warning.unwrap().starts_with("2 "));
    assert!(
        serde_json::from_str::<Request>(r#"{"action":"list","workspace":"elsewhere"}"#).is_err()
    );
    assert!(validate_text("Title", "hidden\u{202e}control", &[]).is_err());
}
#[test]
fn corrupt_settings_can_be_reset_without_losing_notes() {
    let v = Vault::new();
    v.add(
        "alpha",
        "Saved",
        "Keep this note.",
        Scope::Project,
        Status::Active,
        false,
    );
    fs::write(
        v.0.folder("alpha", Scope::Project)
            .unwrap()
            .join("settings.json"),
        "bad",
    )
    .unwrap();
    assert!(v.0.view("alpha", "").is_err());
    v.configure(Capture::Review, 3000, true);
    assert_eq!(v.list("alpha").notes.len(), 1);
}
#[test]
fn filter_handles_every_chunk_boundary_and_crlf() {
    for newline in ["\n", "\r\n"] {
        let source=format!("Hello é🦀{newline}```velum-memory{newline}[{{\"title\":\"Fact\",\"body\":\"Useful\"}}]{newline}```{newline}Tail");
        for split in source.char_indices().map(|(i, _)| i) {
            let mut f = Filter::default();
            let mut out = f.push(&source[..split]);
            out.push_str(&f.push(&source[split..]));
            out.push_str(&f.finish());
            assert_eq!(out, format!("Hello é🦀{newline}{newline}Tail"));
            assert!(!f.invalid);
            assert!(f.proposal.unwrap().contains("Useful"));
        }
    }
    let mut f = Filter::default();
    let mut out = String::new();
    for c in "Hello `normal` text 🦀".chars() {
        out.push_str(&f.push(&c.to_string()));
    }
    out.push_str(&f.finish());
    assert_eq!(out, "Hello `normal` text 🦀");
}
#[test]
fn incomplete_or_oversized_proposals_never_get_saved() {
    for input in [
        "Answer\n```velum-memory\n[{".to_string(),
        format!("Answer\n```velum-memory\n{}\n```", "x".repeat(20001)),
    ] {
        let (text, proposal, invalid) = clean_final(&input);
        assert_eq!(text, "Answer\n");
        assert!(proposal.is_none());
        assert!(invalid);
    }
}
