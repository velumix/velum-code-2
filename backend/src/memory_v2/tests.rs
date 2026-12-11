use super::*;
use crate::memory::Store;

struct Vault {
    _dir: PathBuf,
    v1: Store,
}

impl Vault {
    fn new() -> Self {
        let dir =
            std::env::temp_dir().join(format!("velum-memory-v2-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        Self {
            _dir: dir.clone(),
            v1: Store::at(dir),
        }
    }

    fn v2(&self) -> &Store2 {
        &self.v1.v2
    }

    fn add(
        &self,
        project: &str,
        title: &str,
        body: &str,
        scope: Scope,
        status: Status,
        pinned: bool,
    ) {
        self.v2()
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
    }
}

impl Drop for Vault {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self._dir);
    }
}

#[test]
fn bm25_prefers_the_note_matching_more_distinctive_terms() {
    let v = Vault::new();
    v.add(
        "alpha",
        "Alpha",
        "The deploy pipeline runs on shared infrastructure with standard retries.",
        Scope::Project,
        Status::Active,
        false,
    );
    v.add(
        "alpha",
        "Beta",
        "Quokka rollback procedure: quokka rollback requires region freeze first.",
        Scope::Project,
        Status::Active,
        false,
    );
    let (prompt, usage, _) = v
        .v2()
        .prepare(
            "alpha",
            "quokka rollback",
            &mut Session::default(),
            None,
            false,
        )
        .unwrap();
    assert_eq!(usage.titles, vec!["Beta".to_string()]);
    assert!(prompt.contains("region freeze"));
}

#[test]
fn chunking_finds_the_right_paragraph_in_a_long_note() {
    let v = Vault::new();
    let filler: Vec<String> = (0..20)
        .map(|i| format!("Filler paragraph {i} about routine standup scheduling habits."))
        .collect();
    let body = format!(
        "{}\n\nQuokka voltage threshold is 4.2 for the north wing.\n\n{}",
        filler[..10].join("\n\n"),
        filler[10..].join("\n\n")
    );
    v.add(
        "alpha",
        "Lab notes",
        &body,
        Scope::Project,
        Status::Active,
        false,
    );
    assert!(chunk_text(&body).len() > 2);
    let (prompt, _, _) = v
        .v2()
        .prepare(
            "alpha",
            "quokka voltage",
            &mut Session::default(),
            None,
            false,
        )
        .unwrap();
    assert!(prompt.contains("4.2 for the north wing"));
}

#[test]
fn save_list_delete_roundtrip_with_revisions_and_tombstones() {
    let v = Vault::new();
    v.add(
        "alpha",
        "Saved",
        "Keep this note.",
        Scope::Project,
        Status::Active,
        false,
    );
    let view = v
        .v2()
        .request(
            "alpha",
            Request::List {
                query: String::new(),
            },
        )
        .unwrap();
    assert_eq!(view.notes.len(), 1);
    let note = &view.notes[0];
    let stale = v.v2().request(
        "alpha",
        Request::Save {
            id: Some(note.meta.id.clone()),
            revision: Some("wrong".into()),
            title: note.meta.title.clone(),
            body: "Edited body.".into(),
            tags: vec![],
            scope: Scope::Project,
            status: Status::Active,
            pinned: false,
        },
    );
    assert!(stale.is_err());
    v.v2()
        .request(
            "alpha",
            Request::Save {
                id: Some(note.meta.id.clone()),
                revision: Some(note.revision.clone()),
                title: note.meta.title.clone(),
                body: "Edited body.".into(),
                tags: vec![],
                scope: Scope::Project,
                status: Status::Active,
                pinned: false,
            },
        )
        .unwrap();
    let view = v
        .v2()
        .request(
            "alpha",
            Request::List {
                query: String::new(),
            },
        )
        .unwrap();
    assert_eq!(view.notes[0].body, "Edited body.");
    v.v2()
        .request(
            "alpha",
            Request::Delete {
                id: view.notes[0].meta.id.clone(),
                revision: view.notes[0].revision.clone(),
            },
        )
        .unwrap();
    // A re-sync of the same v1 note cannot revive the delete.
    v.v2().sync_from_v1("alpha", &view.notes).unwrap();
    let view = v
        .v2()
        .request(
            "alpha",
            Request::List {
                query: String::new(),
            },
        )
        .unwrap();
    assert!(view.notes.is_empty());
}

#[test]
fn sync_imports_v1_notes_once_and_export_writes_obsidian_files() {
    let v = Vault::new();
    v.v1.request(
        "alpha",
        Request::Save {
            id: None,
            revision: None,
            title: "Legacy".into(),
            body: "A v1 note body.".into(),
            tags: vec!["old".into()],
            scope: Scope::Shared,
            status: Status::Active,
            pinned: true,
        },
    )
    .unwrap();
    let v1notes =
        v.v1.request(
            "alpha",
            Request::List {
                query: String::new(),
            },
        )
        .unwrap()
        .notes;
    assert_eq!(v1notes.len(), 1);
    v.v2().sync_from_v1("alpha", &v1notes).unwrap();
    v.v2().sync_from_v1("alpha", &v1notes).unwrap();
    let view = v
        .v2()
        .request(
            "alpha",
            Request::List {
                query: String::new(),
            },
        )
        .unwrap();
    assert_eq!(view.notes.len(), 1);
    assert_eq!(view.notes[0].meta.title, "Legacy");
    let file = v.v2().load().unwrap();
    let out = v.v2().export_obsidian(&file).unwrap();
    let exported: Vec<_> = fs::read_dir(out.join("shared"))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(exported.len(), 1);
    let content = fs::read_to_string(exported[0].path()).unwrap();
    assert!(content.contains("A v1 note body."));
    assert!(content.contains("not read back"));
}

#[test]
fn prepare_respects_budget_and_reuse_window() {
    let v = Vault::new();
    for i in 0..6 {
        v.add(
            "alpha",
            &format!("Pinned {i}"),
            &format!("Important fact number {i} about quokka care."),
            Scope::Project,
            Status::Active,
            true,
        );
    }
    v.v2()
        .request(
            "alpha",
            Request::Configure {
                settings: Settings {
                    enabled: true,
                    capture: Capture::Manual,
                    budget_bytes: 1_000,
                },
            },
        )
        .unwrap();
    let mut session = Session::default();
    let (prompt, usage, _) = v
        .v2()
        .prepare("alpha", "quokka", &mut session, None, false)
        .unwrap();
    assert!(usage.bytes <= 1_000);
    assert!(!usage.titles.is_empty());
    assert!(prompt.contains("quokka"));
    let (_, reuse, _) = v
        .v2()
        .prepare("alpha", "quokka", &mut session, None, false)
        .unwrap();
    assert!(reuse.titles.is_empty());
    assert_eq!(reuse.bytes, 0);
}

#[test]
fn forced_v1_store_delegates_to_v2_without_touching_markdown() {
    let v = Vault::new();
    v.v1.v2.set_forced(true);
    v.v1.request(
        "alpha",
        Request::Save {
            id: None,
            revision: None,
            title: "V2 note".into(),
            body: "Stored in v2 only.".into(),
            tags: vec![],
            scope: Scope::Project,
            status: Status::Active,
            pinned: false,
        },
    )
    .unwrap();
    let markdown: Vec<_> = walk(&v._dir)
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "md"))
        .collect();
    // Only the generated export may exist; no v1 vault files.
    assert!(markdown
        .iter()
        .all(|p| p.components().any(|c| c.as_os_str() == "exports")));
    let view =
        v.v1.request(
            "alpha",
            Request::List {
                query: String::new(),
            },
        )
        .unwrap();
    assert_eq!(view.notes.len(), 1);
    let (prompt, _, _) =
        v.v1.prepare("alpha", "v2 only", &mut Session::default())
            .unwrap();
    assert!(prompt.contains("Stored in v2 only."));
}

#[test]
fn fts_candidates_narrow_to_matching_notes_but_keep_pinned() {
    let v = Vault::new();
    v.add(
        "alpha",
        "Alpha",
        "The deploy pipeline runs on shared infrastructure.",
        Scope::Project,
        Status::Active,
        false,
    );
    v.add(
        "alpha",
        "Beta",
        "Quokka rollback requires region freeze first.",
        Scope::Project,
        Status::Active,
        false,
    );
    v.add(
        "alpha",
        "Pinned",
        "Unrelated pinned note about standups.",
        Scope::Project,
        Status::Active,
        true,
    );
    let ids = fts_candidates(&v.v1.v2.root, "quokka").expect("fts candidates");
    assert_eq!(ids.len(), 1);
    assert!(ids.iter().any(|id| id.starts_with("beta--")));
    let (prompt, usage, _) = v
        .v2()
        .prepare("alpha", "quokka", &mut Session::default(), None, false)
        .unwrap();
    assert!(usage.titles.contains(&"Beta".to_string()));
    assert!(usage.titles.contains(&"Pinned".to_string()));
    assert!(!usage.titles.contains(&"Alpha".to_string()));
    assert!(prompt.contains("region freeze"));
}

#[test]
fn json_store_migrates_to_sqlite_once() {
    let v = Vault::new();
    let dir = v.v1.v2.root.clone();
    fs::create_dir_all(&dir).unwrap();
    let json = serde_json::json!({
        "version": 1,
        "settings": {},
        "records": [{
            "id": "legacy--1",
            "title": "Legacy",
            "body": "Migrated body.",
            "tags": [],
            "scope": "shared",
            "project_key": "whatever",
            "project_path": "alpha",
            "bot_id": null,
            "status": "active",
            "pinned": false,
            "kind": "fact",
            "source": "v1 import",
            "created_at": 1,
            "updated_at": 2,
            "use_count": 0,
            "last_used": 2,
            "boost": 0.0
        }],
        "tombstones": []
    });
    fs::write(
        dir.join("store.json"),
        serde_json::to_string_pretty(&json).unwrap(),
    )
    .unwrap();
    let view = v
        .v2()
        .request(
            "alpha",
            Request::List {
                query: String::new(),
            },
        )
        .unwrap();
    assert_eq!(view.notes.len(), 1);
    assert_eq!(view.notes[0].body, "Migrated body.");
    assert!(dir.join("store.db").exists());
    assert!(dir.join("store.json.migrated").exists());
    let view = v
        .v2()
        .request(
            "beta",
            Request::List {
                query: String::new(),
            },
        )
        .unwrap();
    assert_eq!(view.notes.len(), 1);
}

#[test]
fn ranked_notes_return_scored_excerpts_with_reasons() {
    let v = Vault::new();
    v.add(
        "alpha",
        "Deploy",
        "Deployments use the blue green pipeline with canary checks.",
        Scope::Project,
        Status::Active,
        false,
    );
    v.add(
        "alpha",
        "Lunch",
        "The team prefers concise status updates at noon.",
        Scope::Project,
        Status::Active,
        false,
    );
    let hits = v
        .v2()
        .ranked_notes("alpha", "blue green deployment pipeline", 4)
        .unwrap();
    assert!(!hits.is_empty());
    assert!(hits
        .iter()
        .any(|h| h.title == "Deploy" && h.excerpt.contains("blue")));
    assert!(hits.iter().all(|h| !h.reason.is_empty() && h.score > 0.0));
}

#[test]
fn jaccard_flags_paraphrases_and_not_unrelated_text() {
    assert!(
        jaccard(
            "use sqlite for the local store",
            "use sqlite for local store"
        ) > 0.5
    );
    assert!(
        jaccard(
            "use sqlite for the local store",
            "deploy with kubernetes tomorrow"
        ) < 0.3
    );
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    let mut stack = vec![dir.to_path_buf()];
    while let Some(top) = stack.pop() {
        let Ok(entries) = fs::read_dir(&top) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                out.push(path);
            }
        }
    }
    out
}
