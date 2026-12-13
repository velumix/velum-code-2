use super::*;

pub(super) fn shorten(text: &str, limit: usize) -> String {
    let mut n = text.len().min(limit);
    while !text.is_char_boundary(n) {
        n -= 1;
    }
    text[..n].into()
}
pub(super) fn key(workspace: &str, card: &str) -> String {
    format!(
        "{:x}",
        Sha256::digest(format!("{workspace}\n{card}").as_bytes())
    )
}
pub(crate) fn canonical(workspace: &str) -> Result<String, String> {
    let p = PathBuf::from(workspace)
        .canonicalize()
        .map_err(|e| e.to_string())?;
    if !p.is_dir() {
        return Err("Choose a workspace folder.".into());
    }
    let p = p.to_string_lossy().into_owned();
    Ok(if cfg!(windows) { p.to_lowercase() } else { p })
}
impl Store {
    pub(super) fn load(path: PathBuf) -> Self {
        let result: Result<Snapshot, String> = (|| {
            let file = fs::File::open(&path).map_err(|e| e.to_string())?;
            let mut bytes = vec![];
            file.take(4 * 1024 * 1024 + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| e.to_string())?;
            if bytes.len() > 4 * 1024 * 1024 {
                return Err("Schedule storage exceeds its limit.".into());
            }
            let s: Snapshot = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            if s.jobs.len() > 500 || s.runs.len() > 100 {
                return Err("Schedule storage exceeds its limits.".into());
            }
            Ok(s)
        })();
        let mut read_only = false;
        let (mut state, warning) = match result {
            Ok(s) => (s, None),
            Err(_) if !path.exists() => (Snapshot::default(), None),
            Err(e) => {
                let backup = path.with_extension(format!("corrupt-{}.json", uuid::Uuid::new_v4()));
                let recovery = match fs::copy(&path, &backup) {
                    Ok(_) => format!("The original file was preserved at {}.", backup.display()),
                    Err(error) => {
                        read_only = true;
                        format!("Could not preserve the original file ({error}). Repair {} before changing schedules.",path.display())
                    }
                };
                (
                    Snapshot {
                        enabled: false,
                        ..Snapshot::default()
                    },
                    Some(format!(
                        "Schedules could not be loaded; automation is paused. {recovery} {e}"
                    )),
                )
            }
        };
        // Never replay a possibly partially completed task after a process crash.
        let mut recovered = false;
        for run in &mut state.runs {
            if run.status == "running" {
                recovered = true;
                run.status = "interrupted".into();
                run.finished_at = Some(now());
                run.detail =
                    "Velum stopped during this run. Check partial changes before running it again."
                        .into();
                if let Some(job) = state.jobs.iter_mut().find(|j| j.id == run.job_id) {
                    job.paused = true;
                    job.status = "interrupted".into();
                }
            }
        }
        if recovered {
            let _ = storage::write_json(&path, &state);
        }
        Self {
            path,
            state: Mutex::new(state),
            warning: Mutex::new(warning),
            read_only,
            stopped: AtomicBool::new(false),
            last_tick: AtomicU64::new(0),
        }
    }
    pub(super) fn edit<T>(
        &self,
        f: impl FnOnce(&mut Snapshot) -> Result<T, String>,
    ) -> Result<T, String> {
        if self.read_only {
            return Err("Schedule storage needs repair before changes can be saved.".into());
        }
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut next = state.clone();
        let result = f(&mut next)?;
        // Never write a snapshot exceeding the 4 MB load limit on next startup.
        while next.runs.len() > 1
            && serde_json::to_vec(&next).is_ok_and(|bytes| bytes.len() > 3_500_000)
        {
            if let Some(ix) = next.runs.iter().position(|r| r.status != "running") {
                next.runs.remove(ix);
            } else {
                break;
            }
        }
        storage::write_json(&self.path, &next)?;
        *state = next;
        Ok(result)
    }
    pub fn view(&self) -> View {
        let last_tick = self.last_tick.load(Ordering::Acquire);
        View {
            snapshot: self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone(),
            warning: self
                .warning
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone(),
            scheduler_alive: last_tick > 0
                && !self.stopped.load(Ordering::Acquire)
                && now().saturating_sub(last_tick) <= 15,
        }
    }
    /// Pause every non-complete job assigned to a bot that was removed, so
    /// orphaned schedules surface immediately instead of failing per tick.
    pub fn pause_for_bot(&self, bot_id: &str) -> Result<usize, String> {
        self.edit(|s| {
            let mut count = 0;
            for job in &mut s.jobs {
                if job.assignment.bot_id == bot_id && job.status != "complete" && !job.paused {
                    job.paused = true;
                    job.status = "blocked".into();
                    job.last_error =
                        "The assigned bot was removed. Reassign the task or restore the bot, then resume."
                            .into();
                    count += 1;
                }
            }
            Ok(count)
        })
    }
    /// Drop jobs (and their runs) for a workspace folder that no longer
    /// exists, so they cannot accumulate against the 500-job cap.
    pub fn purge_workspace(&self, workspace: &str) -> Result<usize, String> {
        self.edit(|s| {
            let before = s.jobs.len();
            let ids: Vec<String> = s
                .jobs
                .iter()
                .filter(|j| j.workspace == workspace)
                .map(|j| j.id.clone())
                .collect();
            s.jobs.retain(|j| j.workspace != workspace);
            s.runs
                .retain(|r| r.workspace != workspace && !ids.contains(&r.job_id));
            Ok(before - s.jobs.len())
        })
    }
    pub fn managed(&self, id: &str) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .runs
            .iter()
            .any(|r| r.session_id == id && r.status == "running")
    }
    pub fn sync(&self, workspace: &str, board: &kanban::Board) -> Result<(), String> {
        let workspace = canonical(workspace)?;
        let desired = board
            .cards
            .iter()
            .filter_map(|c| c.assignment.as_ref().map(|a| (c, a)))
            .collect::<Vec<_>>();
        let unchanged = {
            let s = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let existing = s
                .jobs
                .iter()
                .filter(|j| j.workspace == workspace)
                .collect::<Vec<_>>();
            existing.len() == desired.len()
                && desired.iter().all(|(c, a)| {
                    existing.iter().any(|j| {
                        j.card_id == c.id
                            && j.title == c.title
                            && j.blocked_by == kanban::blockers(board, c)
                            && j.due_date == c.due_date
                            && j.priority == c.priority
                            && j.assignment == **a
                            && (if c.column == "done" || c.column == "review" {
                                j.status == "complete"
                            } else {
                                j.status != "complete"
                            })
                    })
                })
        };
        if unchanged {
            return Ok(());
        }
        self.edit(|s| {
            s.jobs.retain(|j| {
                j.workspace != workspace || desired.iter().any(|(c, _)| c.id == j.card_id)
            });
            for (card, assignment) in desired {
                let id = key(&workspace, &card.id);
                let complete = card.column == "done" || card.column == "review";
                let blocked_by = kanban::blockers(board, card);
                if let Some(job) = s.jobs.iter_mut().find(|j| j.id == id) {
                    if job.assignment != *assignment || job.status == "complete" && !complete {
                        let only_auto_toggled = job.assignment.bot_id == assignment.bot_id
                            && job.assignment.cron == assignment.cron
                            && job.assignment.timezone == assignment.timezone
                            && job.status != "complete";
                        let was_running = job.status == "running";
                        job.assignment = assignment.clone();
                        job.next_run = next_due(&assignment.cron, &assignment.timezone, now())?;
                        if !only_auto_toggled {
                            job.paused = false;
                            job.chain = 0;
                            job.handoff.clear();
                            job.failures = 0;
                            job.last_error.clear();
                        }
                        if !was_running {
                            job.status = if assignment.automatic {
                                "scheduled"
                            } else {
                                "approval"
                            }
                            .into();
                        }
                    }
                    job.title = card.title.clone();
                    job.blocked_by = blocked_by;
                    job.due_date = card.due_date.clone();
                    job.priority = card.priority.clone();
                    if complete {
                        job.status = "complete".into();
                    } else if job.status != "running" && !job.blocked_by.is_empty() {
                        job.status = "waiting".into();
                    } else if job.status == "waiting" {
                        job.status = if assignment.automatic {
                            "scheduled"
                        } else {
                            "approval"
                        }
                        .into();
                    }
                } else {
                    if s.jobs.len() >= 500 {
                        return Err("Up to 500 scheduled tasks are supported.".into());
                    }
                    s.jobs.push(Job {
                        id,
                        workspace: workspace.clone(),
                        card_id: card.id.clone(),
                        title: card.title.clone(),
                        blocked_by: blocked_by.clone(),
                        due_date: card.due_date.clone(),
                        priority: card.priority.clone(),
                        assignment: assignment.clone(),
                        next_run: next_due(&assignment.cron, &assignment.timezone, now())?,
                        paused: false,
                        status: if complete {
                            "complete"
                        } else if !blocked_by.is_empty() {
                            "waiting"
                        } else if assignment.automatic {
                            "scheduled"
                        } else {
                            "approval"
                        }
                        .into(),
                        last_error: String::new(),
                        failures: 0,
                        chain: 0,
                        handoff: String::new(),
                        day: 0,
                        day_runs: 0,
                    });
                }
            }
            Ok(())
        })
    }
}
