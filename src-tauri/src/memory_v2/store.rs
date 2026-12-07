use super::*;

pub struct Store2 {
    pub(super) root: PathBuf,
    lock: Mutex<()>,
    force: AtomicBool,
    force_off: AtomicBool,
}

impl Store2 {
    pub fn at(v1root: &Path) -> Self {
        Self {
            root: v1root.join(".v2"),
            lock: Mutex::new(()),
            force: AtomicBool::new(false),
            force_off: AtomicBool::new(false),
        }
    }

    pub(crate) fn forced(&self) -> bool {
        self.force.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn set_forced(&self, value: bool) {
        self.force.store(value, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(crate) fn set_force_off(&self, value: bool) {
        self.force_off.store(value, Ordering::Relaxed);
    }

    pub(crate) fn disabled(&self) -> bool {
        self.force_off.load(Ordering::Relaxed)
    }

    fn db_path(&self) -> PathBuf {
        self.root.join("store.db")
    }

    fn open(&self) -> Result<Connection, String> {
        fs::create_dir_all(&self.root).map_err(|e| e.to_string())?;
        let mut conn = Connection::open(self.db_path()).map_err(|e| e.to_string())?;
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(|e| e.to_string())?;
        conn.execute_batch(SCHEMA).map_err(|e| e.to_string())?;
        Self::migrate_json(&mut conn, &self.root)?;
        let version: i64 = conn
            .query_row("SELECT value FROM meta WHERE key = 'version'", [], |row| {
                row.get(0)
            })
            .unwrap_or(0);
        if version > STORE_VERSION as i64 {
            return Err("Memory v2 store was written by a newer app.".into());
        }
        Ok(conn)
    }

    /// One-time import of the slice-1a JSON store. Runs only when the JSON
    /// file exists and the database holds no records yet.
    fn migrate_json(conn: &mut Connection, root: &Path) -> Result<(), String> {
        let json = root.join("store.json");
        if !json.exists() {
            return Ok(());
        }
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM records", [], |row| row.get(0))
            .map_err(|e| e.to_string())?;
        if count > 0 {
            return Ok(());
        }
        let raw = fs::read_to_string(&json).map_err(|e| e.to_string())?;
        let file: File =
            serde_json::from_str(&raw).map_err(|_| "Memory v2 JSON store is unreadable.")?;
        Self::persist_conn(conn, &file)?;
        let _ = fs::rename(&json, root.join("store.json.migrated"));
        Ok(())
    }

    pub(super) fn load(&self) -> Result<File, String> {
        let conn = self.open()?;
        let mut records = vec![];
        let mut stmt = conn
            .prepare(
                "SELECT id, title, body, tags, scope, project_key, project_path, bot_id, status, pinned, kind, source, created_at, updated_at, use_count, last_used, boost FROM records",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| {
                let tags_json: String = row.get(3)?;
                Ok(Record {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    body: row.get(2)?,
                    tags: serde_json::from_str(&tags_json).unwrap_or_default(),
                    scope: scope_from(row.get::<_, String>(4)?),
                    project_key: row.get(5)?,
                    project_path: row.get(6)?,
                    bot_id: row.get(7)?,
                    status: status_from(row.get::<_, String>(8)?),
                    pinned: row.get::<_, i64>(9)? != 0,
                    kind: row.get(10)?,
                    source: row.get(11)?,
                    created_at: row.get::<_, i64>(12)? as u64,
                    updated_at: row.get::<_, i64>(13)? as u64,
                    use_count: row.get::<_, i64>(14)? as u64,
                    last_used: row.get::<_, i64>(15)? as u64,
                    boost: row.get(16)?,
                })
            })
            .map_err(|e| e.to_string())?;
        for row in rows {
            records.push(row.map_err(|e| e.to_string())?);
        }
        let mut settings = HashMap::new();
        let mut stmt = conn
            .prepare("SELECT project_key, enabled, capture, budget_bytes FROM settings")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    Settings {
                        enabled: row.get::<_, i64>(1)? != 0,
                        capture: capture_from(row.get::<_, String>(2)?),
                        budget_bytes: row.get::<_, i64>(3)? as usize,
                    },
                ))
            })
            .map_err(|e| e.to_string())?;
        for row in rows {
            let (key, value) = row.map_err(|e| e.to_string())?;
            settings.insert(key, value);
        }
        let mut tombstones = vec![];
        let mut stmt = conn
            .prepare("SELECT id FROM tombstones")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        for row in rows {
            tombstones.push(row.map_err(|e| e.to_string())?);
        }
        Ok(File {
            version: STORE_VERSION,
            settings,
            records,
            tombstones,
        })
    }

    fn save_file(&self, file: &File) -> Result<(), String> {
        let mut conn = self.open()?;
        Self::persist_conn(&mut conn, file)
    }

    fn persist_conn(conn: &mut Connection, file: &File) -> Result<(), String> {
        // Full rewrite per mutation inside one transaction: simple and correct
        // at this scale (at most 2000 small records on local storage).
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        tx.execute_batch(
            "DELETE FROM records; DELETE FROM records_fts; DELETE FROM settings; DELETE FROM tombstones;",
        )
        .map_err(|e| e.to_string())?;
        for record in &file.records {
            tx.execute(
                "INSERT INTO records (id, title, body, tags, scope, project_key, project_path, bot_id, status, pinned, kind, source, created_at, updated_at, use_count, last_used, boost) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    record.id,
                    record.title,
                    record.body,
                    serde_json::to_string(&record.tags).unwrap_or_default(),
                    scope_to(&record.scope),
                    record.project_key,
                    record.project_path,
                    record.bot_id,
                    status_to(&record.status),
                    i64::from(record.pinned),
                    record.kind,
                    record.source,
                    record.created_at as i64,
                    record.updated_at as i64,
                    record.use_count as i64,
                    record.last_used as i64,
                    record.boost,
                ],
            )
            .map_err(|e| e.to_string())?;
            tx.execute(
                "INSERT INTO records_fts (id, title, tags, body) VALUES (?, ?, ?, ?)",
                params![record.id, record.title, record.tags.join(" "), record.body],
            )
            .map_err(|e| e.to_string())?;
        }
        for (key, settings) in &file.settings {
            tx.execute(
                "INSERT INTO settings (project_key, enabled, capture, budget_bytes) VALUES (?, ?, ?, ?)",
                params![
                    key,
                    i64::from(settings.enabled),
                    capture_to(&settings.capture),
                    settings.budget_bytes as i64
                ],
            )
            .map_err(|e| e.to_string())?;
        }
        for id in &file.tombstones {
            tx.execute("INSERT INTO tombstones (id) VALUES (?)", params![id])
                .map_err(|e| e.to_string())?;
        }
        tx.execute(
            "INSERT INTO meta (key, value) VALUES ('version', ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![STORE_VERSION as i64],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(())
    }

    fn settings_for(file: &File, key: &str) -> Settings {
        file.settings.get(key).cloned().unwrap_or_default()
    }

    fn scoped<'a>(file: &'a File, key: &str) -> Vec<&'a Record> {
        file.records
            .iter()
            .filter(|r| {
                r.scope == Scope::Shared || (r.scope == Scope::Project && r.project_key == key)
            })
            .collect()
    }

    /// One-way sync: adopt v1 notes this store has never seen. Existing v2
    /// records and tombstones are never touched, so v2 stays the truth once
    /// active and deletes cannot be revived by a re-sync.
    pub(crate) fn sync_from_v1(&self, workspace: &str, notes: &[Note]) -> Result<(), String> {
        let _guard = self.lock.lock().map_err(|_| "Memory is busy.")?;
        let mut file = self.load()?;
        let key = crate::memory::project_key(workspace);
        let mut known: HashSet<String> = file
            .records
            .iter()
            .map(|r| r.id.clone())
            .chain(file.tombstones.iter().cloned())
            .collect();
        let mut changed = false;
        for note in notes {
            if known.contains(note.meta.id.as_str()) {
                continue;
            }
            known.insert(note.meta.id.clone());
            let now = crate::memory::now();
            file.records.push(Record {
                id: note.meta.id.clone(),
                title: note.meta.title.clone(),
                body: note.body.clone(),
                tags: note.meta.tags.clone(),
                scope: note.meta.scope,
                project_key: key.clone(),
                project_path: workspace.into(),
                bot_id: None,
                status: note.meta.status,
                pinned: note.meta.pinned,
                kind: if note.meta.tags.iter().any(|t| t == "lesson") {
                    "lesson".into()
                } else {
                    "fact".into()
                },
                source: format!("v1 import: {}", note.meta.source),
                created_at: note.meta.created_at,
                updated_at: note.meta.updated_at,
                use_count: 0,
                last_used: now,
                boost: 0.0,
            });
            changed = true;
        }
        if changed {
            file.version = STORE_VERSION;
            self.save_file(&file)?;
        }
        Ok(())
    }

    pub(crate) fn has_records(&self, workspace: &str) -> Result<bool, String> {
        let _guard = self.lock.lock().map_err(|_| "Memory is busy.")?;
        let file = self.load()?;
        let key = crate::memory::project_key(workspace);
        Ok(Self::scoped(&file, &key)
            .iter()
            .any(|r| r.status == Status::Active))
    }

    fn view(file: &File, key: &str, query: &str) -> View {
        let mut notes: Vec<Note> = Self::scoped(file, key)
            .into_iter()
            .map(|r| {
                let rev = revision(r);
                Note::detached(
                    Meta {
                        id: r.id.clone(),
                        title: r.title.clone(),
                        tags: r.tags.clone(),
                        scope: r.scope,
                        status: r.status,
                        pinned: r.pinned,
                        created_at: r.created_at,
                        updated_at: r.updated_at,
                        source: r.source.clone(),
                    },
                    r.body.clone(),
                    rev,
                )
            })
            .collect();
        notes.sort_by(|a, b| {
            b.meta
                .updated_at
                .cmp(&a.meta.updated_at)
                .then(a.meta.id.cmp(&b.meta.id))
        });
        if !query.trim().is_empty() {
            let q = query.to_lowercase();
            notes.retain(|n| {
                format!("{} {} {}", n.meta.title, n.meta.tags.join(" "), n.body)
                    .to_lowercase()
                    .contains(&q)
            });
        }
        View {
            root: String::new(),
            settings: Self::settings_for(file, key),
            notes,
            warning: None,
        }
    }

    pub(crate) fn request(&self, workspace: &str, request: Request) -> Result<View, String> {
        let _guard = self.lock.lock().map_err(|_| "Memory is busy.")?;
        let key = crate::memory::project_key(workspace);
        let mut file = self.load()?;
        match request {
            Request::List { query } => return Ok(Self::view(&file, &key, &query)),
            Request::Configure { settings } => {
                crate::memory::validate_settings(&settings)?;
                file.settings.insert(key.clone(), settings);
            }
            Request::Save {
                id,
                revision: rev,
                title,
                body,
                tags,
                scope,
                status,
                pinned,
            } => {
                crate::memory::validate_text(&title, &body, &tags)?;
                if let Some(id) = &id {
                    crate::memory::validate_id(id)?;
                    let record = file
                        .records
                        .iter_mut()
                        .find(|r| &r.id == id)
                        .ok_or("This note no longer exists. Refresh the vault.")?;
                    if revision(record) != rev.unwrap_or_default() {
                        return Err(
                            "This note changed elsewhere. Refresh to load the latest copy before saving."
                                .into(),
                        );
                    }
                    record.title = title.trim().into();
                    record.body = body.trim().into();
                    record.tags = tags;
                    record.scope = scope;
                    record.status = status;
                    record.pinned = pinned;
                    record.project_key = key.clone();
                    record.project_path = workspace.into();
                    record.updated_at = crate::memory::now();
                    record.use_count += 1;
                } else {
                    if file.records.iter().any(|r| {
                        r.status != Status::Archived
                            && r.scope == scope
                            && crate::memory::normalized(&r.body)
                                == crate::memory::normalized(&body)
                    }) {
                        return Ok(Self::view(&file, &key, ""));
                    }
                    if file.records.len() >= MAX_RECORDS {
                        return Err(
                            "This vault has reached its note limit. Remove old notes before adding more."
                                .into(),
                        );
                    }
                    let slug: String = title
                        .to_lowercase()
                        .chars()
                        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                        .take(48)
                        .collect();
                    let now = crate::memory::now();
                    file.records.push(Record {
                        id: format!("{}--{}", slug.trim_matches('-'), uuid::Uuid::new_v4()),
                        title: title.trim().into(),
                        body: body.trim().into(),
                        tags,
                        scope,
                        project_key: key.clone(),
                        project_path: workspace.into(),
                        bot_id: None,
                        status,
                        pinned,
                        kind: "fact".into(),
                        source: "Saved by you".into(),
                        created_at: now,
                        updated_at: now,
                        use_count: 0,
                        last_used: now,
                        boost: 0.0,
                    });
                }
            }
            Request::SaveLesson { title, body } => {
                let tags = vec!["lesson".to_string(), "correction".to_string()];
                crate::memory::validate_text(&title, &body, &tags)?;
                if let Some(record) = file.records.iter_mut().find(|r| {
                    r.scope == Scope::Project
                        && r.project_key == key
                        && r.status != Status::Archived
                        && r.body.trim() == body.trim()
                }) {
                    if record.status == Status::Active && record.pinned {
                        return Ok(Self::view(&file, &key, ""));
                    }
                    for tag in ["lesson", "correction"] {
                        if record.tags.len() < 12 && !record.tags.iter().any(|t| t == tag) {
                            record.tags.push(tag.into());
                        }
                    }
                    record.title = title.trim().into();
                    record.status = Status::Active;
                    record.pinned = true;
                    record.kind = "lesson".into();
                    record.source = "Reviewed correction".into();
                    record.updated_at = crate::memory::now();
                    record.boost = 4.0;
                } else {
                    if file.records.len() >= MAX_RECORDS {
                        return Err(
                            "This vault has reached its note limit. Remove old notes before adding more."
                                .into(),
                        );
                    }
                    let slug: String = title
                        .to_lowercase()
                        .chars()
                        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                        .take(48)
                        .collect();
                    let now = crate::memory::now();
                    file.records.push(Record {
                        id: format!("{}--{}", slug.trim_matches('-'), uuid::Uuid::new_v4()),
                        title: title.trim().into(),
                        body: body.trim().into(),
                        tags,
                        scope: Scope::Project,
                        project_key: key.clone(),
                        project_path: workspace.into(),
                        bot_id: None,
                        status: Status::Active,
                        pinned: true,
                        kind: "lesson".into(),
                        source: "Reviewed correction".into(),
                        created_at: now,
                        updated_at: now,
                        use_count: 0,
                        last_used: now,
                        boost: 4.0,
                    });
                }
            }
            Request::Delete { id, revision: rev } => {
                crate::memory::validate_id(&id)?;
                let pos = file
                    .records
                    .iter()
                    .position(|r| r.id == id)
                    .ok_or("This note no longer exists.")?;
                if revision(&file.records[pos]) != rev {
                    return Err("This note changed elsewhere. Refresh before deleting it.".into());
                }
                file.records.remove(pos);
                if !file.tombstones.iter().any(|t| t == &id) {
                    file.tombstones.push(id);
                }
            }
        }
        file.version = STORE_VERSION;
        self.save_file(&file)?;
        let _ = self.export_obsidian(&file);
        Ok(Self::view(&file, &key, ""))
    }

    pub(crate) fn capture(
        &self,
        workspace: &str,
        text: &str,
        mode: Capture,
        provider: &str,
    ) -> Result<usize, String> {
        if mode == Capture::Manual {
            return Ok(0);
        }
        let key = crate::memory::project_key(workspace);
        let settings = Self::settings_for(&self.load()?, &key);
        if !settings.enabled || settings.capture == Capture::Manual {
            return Ok(0);
        }
        let proposals: Vec<Proposal> = serde_json::from_str(text)
            .map_err(|_| "The agent's memory suggestion was malformed; nothing was saved.")?;
        if proposals.len() > 2 {
            return Err("The agent suggested too many memories; nothing was saved.".into());
        }
        for note in &proposals {
            crate::memory::validate_text(&note.title, &note.body, &note.tags)?;
            if note.body.len() > 1_200 {
                return Err("The memory suggestion was too long; nothing was saved.".into());
            }
        }
        let mut added = 0;
        for note in proposals {
            let before = self.load()?.records.len();
            let collision = self.load()?.records.iter().any(|r| {
                crate::memory::normalized(&r.title) == crate::memory::normalized(&note.title)
                    && r.status == Status::Active
            });
            // Near-duplicates (paraphrases) go to Review as merge candidates
            // instead of silently piling up as separate active notes.
            let near_duplicate = self.load()?.records.iter().any(|r| {
                r.status == Status::Active
                    && r.scope == Scope::Project
                    && r.project_key == key
                    && jaccard(&r.body, &note.body) > 0.85
            });
            let status = if mode == Capture::Automatic
                && settings.capture == Capture::Automatic
                && !collision
                && !near_duplicate
            {
                Status::Active
            } else {
                Status::Pending
            };
            let saved_body = note.body.clone();
            self.request(
                workspace,
                Request::Save {
                    id: None,
                    revision: None,
                    title: note.title,
                    body: note.body,
                    tags: note.tags,
                    scope: Scope::Project,
                    status,
                    pinned: false,
                },
            )?;
            if self.load()?.records.len() > before {
                added += 1;
                let mut file = self.load()?;
                if let Some(record) = file.records.iter_mut().find(|r| {
                    r.scope == Scope::Project
                        && r.project_key == key
                        && crate::memory::normalized(&r.body)
                            == crate::memory::normalized(&saved_body)
                }) {
                    record.source = format!("{provider} conversation");
                }
                self.save_file(&file)?;
            }
        }
        Ok(added)
    }

    /// One-way Obsidian-readable export. Generated files are never read back.
    pub(super) fn export_obsidian(&self, file: &File) -> Result<PathBuf, String> {
        let out = self.root.join("exports");
        let mut dirs: HashSet<PathBuf> = HashSet::new();
        for record in &file.records {
            let dir = match record.scope {
                Scope::Shared => out.join("shared"),
                Scope::Project => out.join("projects").join(&record.project_key),
            };
            dirs.insert(dir.clone());
        }
        for dir in &dirs {
            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        for record in &file.records {
            let safe: String = record
                .id
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '-' {
                        c
                    } else {
                        '-'
                    }
                })
                .collect();
            let dir = match record.scope {
                Scope::Shared => out.join("shared"),
                Scope::Project => out.join("projects").join(&record.project_key),
            };
            let tags = record
                .tags
                .iter()
                .map(|t| format!("\"{}\"", t.replace('"', "'")))
                .collect::<Vec<_>>()
                .join(", ");
            let content = format!(
                "---\ntitle: \"{}\"\ntags: [{}]\nupdated: {}\nvelum_v2: {}\n---\n\n{}\n\n<!-- Generated by Velum memory v2; edits here are not read back. -->\n",
                record.title.replace('"', "'"),
                tags,
                record.updated_at,
                record.id,
                record.body.trim()
            );
            crate::memory::atomic_write(&dir.join(format!("{safe}.md")), &content)?;
        }
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare(
        &self,
        workspace: &str,
        prompt: &str,
        session: &mut Session,
        budget: Option<usize>,
        learn: bool,
    ) -> Result<(String, Usage, Capture), String> {
        let _guard = self.lock.lock().map_err(|_| "Memory is busy.")?;
        let file = self.load()?;
        let key = crate::memory::project_key(workspace);
        let mut settings = Self::settings_for(&file, &key);
        if let Some(limit) = budget {
            settings.budget_bytes = settings.budget_bytes.min(limit);
        }
        if !learn {
            settings.capture = Capture::Manual;
        }
        if !settings.enabled {
            return Ok((prompt.into(), Usage::default(), Capture::Manual));
        }
        let previous = session.clone();
        session.turn += 1;
        let mut active: Vec<&Record> = Self::scoped(&file, &key)
            .into_iter()
            .filter(|r| r.status == Status::Active)
            .collect();
        let framing = crate::memory::CONTEXT_START.len()
            + crate::memory::CONTEXT_END.len()
            + "Current request:\n".len()
            + if settings.capture == Capture::Manual {
                0
            } else {
                crate::memory::LEARNING.len()
            };
        let excerpt_budget = settings.budget_bytes.saturating_sub(framing);
        let mut context = String::new();
        let withdrawn: Vec<_> = session
            .seen
            .keys()
            .filter(|id| !active.iter().any(|r| &r.id == *id))
            .cloned()
            .collect();
        for id in withdrawn {
            let line = format!("Withdraw earlier memory {id}; it is no longer active.\n");
            if context.len() + line.len() < excerpt_budget {
                context.push_str(&line);
                session.seen.remove(&id);
            }
        }
        if let Some(ids) = fts_candidates(&self.root, prompt) {
            active.retain(|r| r.pinned || ids.contains(&r.id));
        }
        let (ranked, reranked) = rerank(prompt, rank(&active, prompt));
        let mut titles = vec![];
        let mut reasons = vec![];
        let mut used_ids: Vec<String> = vec![];
        let mut chunks_used = 0;
        for hit in ranked {
            if chunks_used >= MAX_CHUNKS {
                break;
            }
            let record = hit.record;
            if session.seen.get(&record.id).is_some_and(|(rev, turn)| {
                rev == &revision(record) && session.turn.saturating_sub(*turn) < 8
            }) {
                continue;
            }
            let header = format!("\n[{}] {}\n", record.id, record.title);
            let room = excerpt_budget.saturating_sub(context.len() + header.len() + 1);
            if room < 40 {
                continue;
            }
            let excerpt = crate::memory::cut(&hit.text, room.min(MAX_EXCERPT_BYTES));
            if !titles.iter().any(|t| t == &record.title) {
                context.push_str(&header);
                titles.push(record.title.clone());
                let base = if record.pinned {
                    "Pinned"
                } else if record.boost > 0.0 {
                    "Lesson boost · BM25 chunk"
                } else {
                    "BM25 chunk"
                };
                reasons.push(if reranked {
                    format!("{base} · Bonsai rerank")
                } else {
                    base.into()
                });
                used_ids.push(record.id.clone());
            }
            context.push_str(excerpt);
            context.push('\n');
            chunks_used += 1;
            session
                .seen
                .insert(record.id.clone(), (revision(record), session.turn));
        }
        let mut prefix = String::new();
        if !context.is_empty() {
            prefix = format!(
                "{}{}{}",
                crate::memory::CONTEXT_START,
                context,
                crate::memory::CONTEXT_END
            );
        }
        if settings.capture != Capture::Manual {
            prefix.push_str(crate::memory::LEARNING);
        }
        if !prefix.is_empty() {
            prefix.push_str("Current request:\n");
        }
        if prefix.len() > settings.budget_bytes {
            prefix.clear();
            titles.clear();
            reasons.clear();
            used_ids.clear();
            *session = previous;
        }
        if !used_ids.is_empty() {
            // Usage feedback: recalled notes gain use_count/last_used so the
            // ranker's usage signal reflects reality. Best-effort only.
            if let Ok(mut fresh) = self.load() {
                let now = crate::memory::now();
                for record in fresh.records.iter_mut() {
                    if used_ids.contains(&record.id) {
                        record.use_count += 1;
                        record.last_used = now;
                    }
                }
                let _ = self.save_file(&fresh);
            }
        }
        let usage = Usage {
            titles,
            reasons,
            bytes: prefix.len(),
            budget_bytes: settings.budget_bytes,
        };
        Ok((
            if prefix.is_empty() {
                prompt.into()
            } else {
                format!("{prefix}{prompt}")
            },
            usage,
            settings.capture,
        ))
    }
}

impl Store2 {
    pub(crate) fn ranked_notes(
        &self,
        workspace: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<crate::memory::RankedNote>, String> {
        let _guard = self.lock.lock().map_err(|_| "Memory is busy.")?;
        let file = self.load()?;
        let key = crate::memory::project_key(workspace);
        let mut active: Vec<&Record> = Self::scoped(&file, &key)
            .into_iter()
            .filter(|r| r.status == Status::Active)
            .collect();
        if let Some(ids) = fts_candidates(&self.root, query) {
            active.retain(|r| r.pinned || ids.contains(&r.id));
        }
        let (ranked, reranked) = rerank(query, rank(&active, query));
        Ok(ranked
            .into_iter()
            .take(limit.clamp(1, 8))
            .map(|hit| crate::memory::RankedNote {
                id: hit.record.id.clone(),
                title: hit.record.title.clone(),
                tags: hit.record.tags.clone(),
                scope: hit.record.scope,
                excerpt: crate::memory::cut(&hit.text, MAX_EXCERPT_BYTES).to_string(),
                score: (hit.score * 100.0).round() / 100.0,
                reason: {
                    let base = if hit.record.pinned {
                        "Pinned"
                    } else if hit.record.boost > 0.0 {
                        "Lesson boost · BM25 chunk"
                    } else {
                        "BM25 chunk"
                    };
                    if reranked {
                        format!("{base} · Bonsai rerank")
                    } else {
                        base.into()
                    }
                },
            })
            .collect())
    }
}
