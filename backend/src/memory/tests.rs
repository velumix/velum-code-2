use super::*;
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
}
impl Drop for Vault {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0.root);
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
