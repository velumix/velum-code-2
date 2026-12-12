use super::*;

impl Store {
    pub fn at(root: PathBuf) -> Self {
        let v2 = crate::memory_v2::Store2::at(&root);
        Self {
            root,
            lock: Mutex::new(()),
            index: Mutex::new(HashMap::new()),
            v2,
        }
    }
    pub(super) fn v2_active(&self) -> bool {
        !self.v2.disabled() && (crate::memory_v2::enabled() || self.v2.forced())
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub(super) fn folder(&self, workspace: &str, scope: Scope) -> Result<PathBuf, String> {
        if !self.root.exists() {
            fs::create_dir_all(&self.root).map_err(|e| e.to_string())?;
        }
        if link(&fs::symlink_metadata(&self.root).map_err(|e| e.to_string())?) {
            return Err("Vault folders cannot be links.".into());
        }
        let parts = match scope {
            Scope::Shared => vec!["shared".into()],
            Scope::Project => vec!["projects".into(), project_key(workspace)],
        };
        let mut path = self.root.clone();
        for part in parts {
            path.push(part);
            if path.exists() {
                if link(&fs::symlink_metadata(&path).map_err(|e| e.to_string())?) {
                    return Err("Vault folders cannot be links.".into());
                }
            } else {
                fs::create_dir(&path).map_err(|e| e.to_string())?;
            }
        }
        Ok(path)
    }
    pub(super) fn settings(&self, workspace: &str) -> Result<Settings, String> {
        let path = self
            .folder(workspace, Scope::Project)?
            .join("settings.json");
        if !path.exists() {
            return Ok(Settings::default());
        }
        let value = read_file(&path)?;
        let settings: Settings = serde_json::from_str(&value)
            .map_err(|_| "Memory settings are invalid. Reset them in the memory panel.")?;
        validate_settings(&settings)?;
        Ok(settings)
    }
    pub(super) fn notes(&self, workspace: &str) -> Result<(Vec<Note>, usize), String> {
        let mut notes = vec![];
        let mut skipped = 0;
        let mut index = self
            .index
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut live = HashSet::new();
        for scope in [Scope::Shared, Scope::Project] {
            let dir = self.folder(workspace, scope)?;
            for item in fs::read_dir(dir)
                .map_err(|e| e.to_string())?
                .take(MAX_NOTES + 1)
            {
                let item = item.map_err(|e| e.to_string())?;
                if item
                    .path()
                    .extension()
                    .is_none_or(|e| !e.eq_ignore_ascii_case("md"))
                {
                    continue;
                }
                if notes.len() >= MAX_NOTES {
                    skipped += 1;
                    continue;
                }
                let path = item.path();
                live.insert(path.clone());
                let stamp = fs::symlink_metadata(&path)
                    .ok()
                    .filter(|m| !link(m) && m.is_file())
                    .and_then(|m| m.modified().ok().map(|t| (t, m.len())));
                let cached = stamp.and_then(|(time, len)| {
                    index
                        .get(&path)
                        .filter(|(t, l, _)| *t == time && *l == len)
                        .map(|(_, _, n)| n.clone())
                });
                match cached.map(Ok).unwrap_or_else(|| read_note(&path, scope)) {
                    Ok(note) => {
                        if let Some((time, len)) = stamp {
                            index.insert(path, (time, len, note.clone()));
                        }
                        notes.push(note);
                    }
                    Err(_) => skipped += 1,
                }
            }
        }
        index.retain(|path, _| live.contains(path));
        notes.sort_by(|a, b| {
            b.meta
                .updated_at
                .cmp(&a.meta.updated_at)
                .then(a.meta.id.cmp(&b.meta.id))
        });
        let mut ids = HashSet::new();
        notes.retain(|note| {
            let unique = ids.insert(note.meta.id.clone());
            if !unique {
                skipped += 1;
            }
            unique
        });
        Ok((notes, skipped))
    }
    pub(super) fn view(&self, workspace: &str, query: &str) -> Result<View, String> {
        let (mut notes, skipped) = self.notes(workspace)?;
        if !query.trim().is_empty() {
            let q = query.to_lowercase();
            notes.retain(|n| {
                format!("{} {} {}", n.meta.title, n.meta.tags.join(" "), n.body)
                    .to_lowercase()
                    .contains(&q)
            });
        }
        Ok(View {root:self.root.display().to_string(),settings:self.settings(workspace)?,notes,warning:(skipped>0).then(||format!("{skipped} unreadable or oversized notes were skipped. Check their Markdown frontmatter in the vault."))})
    }
    pub fn request(&self, workspace: &str, request: Request) -> Result<View, String> {
        let _guard = self.lock.lock().map_err(|_| "Memory is busy.")?;
        if self.v2_active() {
            let (notes, _) = self.notes(workspace)?;
            self.v2.sync_from_v1(workspace, &notes)?;
            let mut out = self.v2.request(workspace, request);
            if let Ok(view) = out.as_mut() {
                view.root = self.root.display().to_string();
            }
            self.index
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clear();
            return out;
        }
        if !matches!(&request, Request::List { .. }) {
            self.index
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clear();
        }
        match request {
            Request::List { query } => return self.view(workspace, &query),
            Request::Configure { settings } => {
                validate_settings(&settings)?;
                let encoded = serde_json::to_string_pretty(&settings)
                    .map_err(|error| format!("Could not encode memory settings: {error}"))?;
                atomic_write(
                    &self
                        .folder(workspace, Scope::Project)?
                        .join("settings.json"),
                    &encoded,
                )?;
            }
            Request::Save {
                id,
                revision,
                title,
                body,
                tags,
                scope,
                status,
                pinned,
            } => {
                self.save(
                    workspace,
                    id,
                    revision,
                    title,
                    body,
                    tags,
                    scope,
                    status,
                    pinned,
                    "Saved by you",
                )?;
            }
            Request::SaveLesson { title, body } => {
                let tags = vec!["lesson".into(), "correction".into()];
                validate_text(&title, &body, &tags)?;
                let (notes, _) = self.notes(workspace)?;
                let existing = notes.iter().find(|note| {
                    note.meta.scope == Scope::Project
                        && note.meta.status != Status::Archived
                        && note.body.trim() == body.trim()
                });
                if existing
                    .is_some_and(|note| note.meta.status == Status::Active && note.meta.pinned)
                {
                    return self.view(workspace, "");
                }
                let mut tags = existing
                    .map(|note| note.meta.tags.clone())
                    .unwrap_or_default();
                for tag in ["lesson", "correction"] {
                    if tags.len() < 12 && !tags.iter().any(|value| value == tag) {
                        tags.push(tag.into());
                    }
                }
                self.save(
                    workspace,
                    existing.map(|note| note.meta.id.clone()),
                    existing.map(|note| note.revision.clone()),
                    title,
                    body,
                    tags,
                    Scope::Project,
                    Status::Active,
                    true,
                    "Reviewed correction",
                )?;
            }
            Request::Delete { id, revision } => {
                validate_id(&id)?;
                let (notes, _) = self.notes(workspace)?;
                let note = notes
                    .iter()
                    .find(|n| n.meta.id == id)
                    .ok_or("This note no longer exists.")?;
                if note.revision != revision {
                    return Err("This note changed elsewhere. Refresh before deleting it.".into());
                }
                fs::remove_file(
                    self.folder(workspace, note.meta.scope)?
                        .join(&note.file_name),
                )
                .map_err(|e| e.to_string())?;
            }
        }
        self.view(workspace, "")
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn save(
        &self,
        workspace: &str,
        id: Option<String>,
        revision: Option<String>,
        title: String,
        body: String,
        tags: Vec<String>,
        scope: Scope,
        status: Status,
        pinned: bool,
        source: &str,
    ) -> Result<(), String> {
        validate_text(&title, &body, &tags)?;
        let (notes, _) = self.notes(workspace)?;
        let existing = if let Some(id) = &id {
            validate_id(id)?;
            Some(
                notes
                    .iter()
                    .find(|n| &n.meta.id == id)
                    .ok_or("This note no longer exists. Refresh the vault.")?,
            )
        } else {
            None
        };
        if let Some(note) = existing {
            if revision.as_deref() != Some(&note.revision) {
                return Err(
                    "This note changed elsewhere. Refresh to load the latest copy before saving."
                        .into(),
                );
            }
        } else if notes.iter().any(|n| {
            n.meta.status != Status::Archived
                && n.meta.scope == scope
                && normalized(&n.body) == normalized(&body)
        }) {
            return Ok(());
        } else if notes.len() >= MAX_NOTES {
            return Err(
                "This vault has reached its note limit. Remove old notes before adding more."
                    .into(),
            );
        }
        let id = id.unwrap_or_else(|| {
            let slug: String = title
                .to_lowercase()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .take(48)
                .collect();
            format!("{}--{}", slug.trim_matches('-'), uuid::Uuid::new_v4())
        });
        let meta = Meta {
            id: id.clone(),
            title: title.trim().into(),
            tags,
            scope,
            status,
            pinned,
            created_at: existing.map(|n| n.meta.created_at).unwrap_or_else(now),
            updated_at: now(),
            source: existing
                .map(|n| n.meta.source.clone())
                .unwrap_or_else(|| source.into()),
        };
        let meta_json = serde_json::to_string(&meta).unwrap_or_default();
        let aliases_json = serde_json::to_string(&vec![&meta.title]).unwrap_or_default();
        let file = format!(
            "---\nvelum: {}\naliases: {}\n---\n\n{}\n",
            meta_json,
            aliases_json,
            body.trim()
        );
        let name = existing
            .filter(|n| n.meta.scope == scope)
            .map(|n| n.file_name.clone())
            .unwrap_or_else(|| format!("{id}.md").into());
        let path = self.folder(workspace, scope)?.join(&name);
        atomic_write(&path, &file)?;
        if let Some(note) = existing {
            if note.meta.scope != scope {
                fs::remove_file(
                    self.folder(workspace, note.meta.scope)?
                        .join(&note.file_name),
                )
                .map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }
    pub fn prepare(
        &self,
        workspace: &str,
        prompt: &str,
        session: &mut Session,
    ) -> Result<(String, Usage, Capture), String> {
        self.prepare_limited(workspace, prompt, session, None, true)
    }
    pub fn prepare_limited(
        &self,
        workspace: &str,
        prompt: &str,
        session: &mut Session,
        budget: Option<usize>,
        learn: bool,
    ) -> Result<(String, Usage, Capture), String> {
        let _guard = self.lock.lock().map_err(|_| "Memory is busy.")?;
        let mut settings = self.settings(workspace)?;
        if let Some(limit) = budget {
            settings.budget_bytes = settings.budget_bytes.min(limit);
        }
        if !learn {
            settings.capture = Capture::Manual;
        }
        if !settings.enabled {
            return Ok((prompt.into(), Usage::default(), Capture::Manual));
        }
        if self.v2_active() {
            let (notes, _) = self.notes(workspace)?;
            self.v2.sync_from_v1(workspace, &notes)?;
            if self.v2.has_records(workspace)? {
                return self.v2.prepare(workspace, prompt, session, budget, learn);
            }
        }
        let previous = session.clone();
        session.turn += 1;
        let (notes, _) = self.notes(workspace)?;
        let active: Vec<_> = notes
            .iter()
            .filter(|n| n.meta.status == Status::Active)
            .collect();
        let framing = CONTEXT_START.len()
            + CONTEXT_END.len()
            + "Current request:\n".len()
            + if settings.capture == Capture::Manual {
                0
            } else {
                LEARNING.len()
            };
        let excerpt_budget = settings.budget_bytes.saturating_sub(framing);
        let mut context = String::new();
        // Withdrawing an edited/archived note takes precedence over adding new excerpts.
        let withdrawn: Vec<_> = session
            .seen
            .keys()
            .filter(|id| !active.iter().any(|n| &n.meta.id == *id))
            .cloned()
            .collect();
        for id in withdrawn {
            let line = format!("Withdraw earlier memory {id}; it is no longer active.\n");
            if context.len() + line.len() < excerpt_budget {
                context.push_str(&line);
                session.seen.remove(&id);
            }
        }
        let words = terms(prompt);
        let mut ranked: Vec<_> = active
            .into_iter()
            .filter_map(|n| {
                let title = terms(&format!("{} {}", n.meta.title, n.meta.tags.join(" ")));
                let body = terms(&n.body);
                let score = words.intersection(&title).count() * 6
                    + words.intersection(&body).count()
                    + if n.meta.pinned { 12 } else { 0 };
                (score > 0).then_some((score, n))
            })
            .collect();
        ranked.sort_by(|(a, an), (b, bn)| {
            b.cmp(a)
                .then(bn.meta.updated_at.cmp(&an.meta.updated_at))
                .then(an.meta.id.cmp(&bn.meta.id))
        });
        let mut titles = vec![];
        let mut reasons = vec![];
        for (score, note) in ranked {
            if titles.len() >= 4 {
                break;
            }
            let _ = score;
            if session
                .seen
                .get(&note.meta.id)
                .is_some_and(|(revision, turn)| {
                    revision == &note.revision && session.turn.saturating_sub(*turn) < 8
                })
            {
                continue;
            }
            let header = format!("\n[{}] {}\n", note.meta.id, note.meta.title);
            let room = excerpt_budget.saturating_sub(context.len() + header.len() + 1);
            if room < 40 {
                continue;
            }
            let paragraph = note
                .body
                .split("\n\n")
                .max_by_key(|p| terms(p).intersection(&words).count())
                .unwrap_or(&note.body);
            let excerpt = cut(paragraph, room.min(1_200));
            context.push_str(&header);
            context.push_str(excerpt);
            context.push('\n');
            titles.push(note.meta.title.clone());
            reasons.push(if note.meta.pinned {
                "Pinned · keyword match".into()
            } else {
                "Keyword match".into()
            });
            session
                .seen
                .insert(note.meta.id.clone(), (note.revision.clone(), session.turn));
        }
        let mut prefix = String::new();
        if !context.is_empty() {
            prefix = format!("{CONTEXT_START}{context}{CONTEXT_END}");
        }
        if settings.capture != Capture::Manual {
            prefix.push_str(LEARNING);
        }
        if !prefix.is_empty() {
            prefix.push_str("Current request:\n");
        }
        // The hard limit includes framing and learning instructions, not just excerpts.
        if prefix.len() > settings.budget_bytes {
            prefix.clear();
            titles.clear();
            *session = previous;
        }
        if prefix.is_empty() {
            reasons.clear();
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

    /// Ranked search for the `vault_search` tool: same scoring as turn-time
    /// recall, but on demand and with excerpts + reasons instead of raw bodies.
    pub fn ranked_notes(
        &self,
        workspace: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<RankedNote>, String> {
        let _guard = self.lock.lock().map_err(|_| "Memory is busy.")?;
        if self.v2_active() {
            let (notes, _) = self.notes(workspace)?;
            self.v2.sync_from_v1(workspace, &notes)?;
            if self.v2.has_records(workspace)? {
                return self.v2.ranked_notes(workspace, query, limit);
            }
        }
        let (notes, _) = self.notes(workspace)?;
        let words = terms(query);
        let mut scored: Vec<(usize, &Note)> = notes
            .iter()
            .filter(|n| n.meta.status == Status::Active)
            .filter_map(|n| {
                let title = terms(&format!("{} {}", n.meta.title, n.meta.tags.join(" ")));
                let body = terms(&n.body);
                let score = words.intersection(&title).count() * 6
                    + words.intersection(&body).count()
                    + if n.meta.pinned { 12 } else { 0 };
                (score > 0 || query.trim().is_empty()).then_some((score, n))
            })
            .collect();
        scored.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then(b.1.meta.updated_at.cmp(&a.1.meta.updated_at))
        });
        Ok(scored
            .into_iter()
            .take(limit.clamp(1, 8))
            .map(|(score, n)| {
                let paragraph = n
                    .body
                    .split("\n\n")
                    .max_by_key(|p| terms(p).intersection(&words).count())
                    .unwrap_or(&n.body);
                RankedNote {
                    id: n.meta.id.clone(),
                    title: n.meta.title.clone(),
                    tags: n.meta.tags.clone(),
                    scope: n.meta.scope,
                    excerpt: cut(paragraph, 1_200).to_string(),
                    score: score as f64,
                    reason: if n.meta.pinned {
                        "Pinned · keyword match".into()
                    } else {
                        "Keyword match".into()
                    },
                }
            })
            .collect())
    }
    pub fn capture(
        &self,
        workspace: &str,
        text: &str,
        mode: Capture,
        provider: &str,
    ) -> Result<usize, String> {
        if mode == Capture::Manual {
            return Ok(0);
        }
        let _guard = self.lock.lock().map_err(|_| "Memory is busy.")?;
        if self.v2_active() {
            let (notes, _) = self.notes(workspace)?;
            self.v2.sync_from_v1(workspace, &notes)?;
            return self.v2.capture(workspace, text, mode, provider);
        }
        let settings = self.settings(workspace)?;
        if !settings.enabled || settings.capture == Capture::Manual {
            return Ok(0);
        }
        let proposals: Vec<Proposal> = serde_json::from_str(text)
            .map_err(|_| "The agent's memory suggestion was malformed; nothing was saved.")?;
        if proposals.len() > 2 {
            return Err("The agent suggested too many memories; nothing was saved.".into());
        }
        for note in &proposals {
            validate_text(&note.title, &note.body, &note.tags)?;
            if note.body.len() > 1_200 {
                return Err("The memory suggestion was too long; nothing was saved.".into());
            }
        }
        let mut added = 0;
        for note in proposals {
            let (before, _) = self.notes(workspace)?;
            let collision = before.iter().any(|n| {
                normalized(&n.meta.title) == normalized(&note.title)
                    && n.meta.status == Status::Active
            });
            let status = if mode == Capture::Automatic
                && settings.capture == Capture::Automatic
                && !collision
            {
                Status::Active
            } else {
                Status::Pending
            };
            self.save(
                workspace,
                None,
                None,
                note.title,
                note.body,
                note.tags,
                Scope::Project,
                status,
                false,
                &format!("{provider} conversation"),
            )?;
            if self.notes(workspace)?.0.len() > before.len() {
                added += 1;
            }
        }
        Ok(added)
    }
}
