//! Durable dashboard messages and validated, dependency-ordered handoffs.
use super::*;
use beads::CreateBeadInput;

pub(super) fn is_chat(b: &Bead) -> bool {
    b.labels.iter().any(|l| l == "convoy-message")
}
pub(super) fn is_handoff(b: &Bead) -> bool {
    b.labels.iter().any(|l| l == "convoy-handoff")
}
pub(super) fn is_readonly_broadcast(b: &Bead) -> bool {
    b.labels.iter().any(|l| l == "convoy-broadcast")
}

const MAX_PEER_TURNS: usize = 4;
const MAX_DELEGATED_TASKS: usize = 12;

fn tag<'a>(b: &'a Bead, key: &str) -> Option<&'a str> {
    b.labels.iter().find_map(|l| l.strip_prefix(key))
}
pub(super) fn is_peer(b: &Bead) -> bool {
    b.labels.iter().any(|l| l == "convoy-peer")
}

pub(super) fn peer_depth(b: &Bead) -> usize {
    tag(b, "peer-turn:")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
}

pub(super) fn peer_from(b: &Bead) -> Option<&str> {
    tag(b, "peer-from:")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AcceptOutcome {
    pub summary: String,
    pub staged_count: usize,
    pub handed_off_to: Option<String>,
    pub waiting_peer: bool,
}

#[derive(Deserialize)]
struct Question {
    to: String,
    message: String,
}

fn peer_task(
    b: &Bead,
    agent: &str,
    provider: &str,
    to: &str,
    recipient: &str,
    message: &str,
) -> Result<(CreateBeadInput, String, Vec<usize>), String> {
    let message = message.trim();
    if message.is_empty() || message.chars().count() > 2400 {
        return Err("Peer messages must be 1–2400 characters.".into());
    }
    let depth = peer_depth(b) + 1;
    if depth > MAX_PEER_TURNS {
        return Err("Conversation limit reached".into());
    }
    parse_provider(recipient)?;
    Ok((
        CreateBeadInput {
            title: format!(
                "{} → {} · {}",
                agent,
                to,
                message
                    .lines()
                    .next()
                    .unwrap()
                    .chars()
                    .take(100)
                    .collect::<String>()
            ),
            description: message.into(),
            kind: BeadKind::Task,
            priority: 1,
            parent_id: Some(b.id.clone()),
            labels: vec![
                "convoy-handoff".into(),
                "convoy-peer".into(),
                format!("peer-from:{agent}"),
                format!("peer-to:{to}"),
                format!("peer-return:{provider}"),
                format!("peer-turn:{depth}"),
            ],
            blocked_by: vec![b.id.clone()],
        },
        recipient.into(),
        vec![],
    ))
}

fn role_provider(cfg: &BeadsTriadConfig, raw: &str) -> Result<(String, String), String> {
    let clean = raw.trim().trim_start_matches('@').to_ascii_lowercase();
    match clean.as_str() {
        "workhorse" | "polecat" => Ok(("workhorse".into(), cfg.workhorse_provider.clone())),
        "specialist" | "architect" => Ok(("specialist".into(), cfg.specialist_provider.clone())),
        "orchestrator" | "mayor" => Ok(("orchestrator".into(), cfg.orchestrator_provider.clone())),
        _ => {
            if let Some(provider) = beads_policy::canonical_provider_from_agent(&clean) {
                let role = beads_policy::role_for_agent(provider, cfg);
                Ok((role.as_str().to_owned(), provider.to_owned()))
            } else {
                Err(format!("Unknown convoy recipient `{raw}`"))
            }
        }
    }
}

fn strip_last_nonempty_line(output: &str) -> &str {
    let trimmed = output.trim_end();
    match trimmed.rsplit_once('\n') {
        Some((head, _)) => head.trim(),
        None => "",
    }
}

fn prepare_peer(b: &Bead, all: &[Bead], prompt: &mut String) {
    let mut history = Vec::new();
    let mut current = b;
    for _ in 0..=MAX_PEER_TURNS {
        if !is_peer(current) {
            history.push(format!(
                "Original task: {}. {}",
                current.title,
                current.close_summary.as_deref().unwrap_or_default()
            ));
            break;
        }
        history.push(format!(
            "{} → {}: {}",
            tag(current, "peer-from:").unwrap_or("agent"),
            tag(current, "peer-to:").unwrap_or("team"),
            current.description
        ));
        let Some(parent) = all
            .iter()
            .find(|x| Some(&x.id) == current.parent_id.as_ref())
        else {
            break;
        };
        current = parent;
    }
    history.reverse();
    let action=match peer_depth(b){
        1=>"Answer the teammate's question directly. The queue delivers your answer back to them.",
        MAX_PEER_TURNS.. =>"Conclude with a short recommendation for the team. This is the last turn.",
        _=>"Respond to the latest message. If clarification is necessary, add a final line CONVOY_REPLY followed by a space and your question. Otherwise conclude for the team."
    };
    *prompt=format!("You are taking part in a public convoy conversation. Do not edit files, run commands or change the queue. Give only your public reply (up to 2400 characters). {action}\nConversation, oldest first:\n{}",history.join("\n"));
}

enum DirectTarget {
    /// Plan/swarm through the Orchestrator (`@orchestrator` or unaddressed).
    Orchestrator(String),
    /// Dispatch immediately to a specific Triad role without an orchestrator round-trip.
    Role { role: &'static str, body: String },
    /// Dispatch immediately to all 3 Triad roles simultaneously in parallel.
    All(String),
    /// Queue a direct follow-up to a specific convoy worker's provider.
    Worker {
        provider: String,
        role: String,
        bead_id: String,
        still_running: bool,
        body: String,
    },
}

fn parse_direct_target(
    message: &str,
    workers: &[ConvoyWorkerView],
    cfg: &BeadsTriadConfig,
) -> Result<DirectTarget, String> {
    let trimmed = message.trim();
    let Some(first) = trimmed.split_whitespace().next() else {
        return Ok(DirectTarget::Orchestrator(String::new()));
    };
    let Some(raw_target) = first.strip_prefix('@') else {
        return Ok(DirectTarget::Orchestrator(trimmed.to_owned()));
    };
    let rest = trimmed[first.len()..].trim();
    let body = if rest.is_empty() {
        trimmed.to_owned()
    } else {
        rest.to_owned()
    };
    match raw_target.to_ascii_lowercase().as_str() {
        "orchestrator" | "mayor" => Ok(DirectTarget::Orchestrator(body)),
        "workhorse" | "polecat" => Ok(DirectTarget::Role {
            role: "workhorse",
            body,
        }),
        "specialist" | "architect" => Ok(DirectTarget::Role {
            role: "specialist",
            body,
        }),
        "all" | "swarm" | "team" => Ok(DirectTarget::All(body)),
        _ => {
            if let Some(worker) = workers
                .iter()
                .rev()
                .find(|w| w.agent_id.eq_ignore_ascii_case(raw_target))
            {
                let accurate_role = match worker.role.as_str() {
                    "orchestrator" | "workhorse" | "specialist" => worker.role.as_str(),
                    _ => beads_policy::role_for_agent(&worker.agent_id, cfg).as_str(),
                };
                Ok(DirectTarget::Worker {
                    provider: worker.provider.clone(),
                    role: accurate_role.to_owned(),
                    bead_id: worker.bead_id.clone(),
                    still_running: worker.status == "running",
                    body,
                })
            } else if raw_target
                .to_ascii_lowercase()
                .rsplit_once("-w")
                .is_some_and(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            {
                Err("This worker is no longer in the convoy. Select a role instead.".into())
            } else {
                Ok(DirectTarget::Orchestrator(trimmed.to_owned()))
            }
        }
    }
}

/// A successful enqueue always means the message is durable. A launch failure
/// is separate so the composer can clear without inviting duplicate sends.
pub fn enqueue(
    app: &AppHandle,
    mut req: ConvoyStartRequest,
    message: &str,
) -> Result<Option<String>, String> {
    let message = message.trim();
    if message.is_empty() || message.chars().count() > 8000 {
        return Err("Send between 1 and 8,000 characters.".into());
    }
    let ws = Path::new(&req.workspace);
    if !ws.is_dir() {
        return Err("Select a workspace first.".into());
    }
    let cfg = beads_policy::current_config(app);
    let state = app.state::<ConvoyRunnerState>();
    let key = ws_key(&req.workspace);

    // Snapshot active convoy metadata briefly — never hold `runs.lock()` across disk I/O.
    let active_snapshot = {
        let map = state.runs.lock().map_err(|_| "Convoy lock poisoned")?;
        map.get(&key)
            .filter(|rt| matches!(rt.view.status.as_str(), "running" | "paused" | "stopping"))
            .map(|rt| {
                (
                    rt.view.status.clone(),
                    rt.view.convoy_id.clone(),
                    rt.view.workers.clone(),
                    rt.include_all_ready,
                )
            })
    };
    if active_snapshot
        .as_ref()
        .is_some_and(|(status, _, _, _)| status == "stopping")
    {
        return Err("Convoy is stopping. Send again once stopped.".into());
    }
    let active_workers = active_snapshot
        .as_ref()
        .map(|(_, _, workers, _)| workers.as_slice())
        .unwrap_or(&[]);
    let target = parse_direct_target(message, active_workers, &cfg)?;

    let parent = match active_snapshot
        .as_ref()
        .and_then(|(_, cid, _, _)| cid.clone())
    {
        Some(existing) => Some(existing),
        None if active_snapshot.is_some() => None,
        None => Some(
            beads::create_bead(
                ws,
                CreateBeadInput {
                    title: format!(
                        "Dispatch · {}",
                        message
                            .lines()
                            .next()
                            .unwrap()
                            .chars()
                            .take(90)
                            .collect::<String>()
                    ),
                    description: String::new(),
                    kind: BeadKind::Convoy,
                    priority: 2,
                    parent_id: None,
                    labels: vec!["dashboard".into()],
                    blocked_by: vec![],
                },
            )?
            .id,
        ),
    };

    let mut created_ids: Vec<String> = Vec::new();
    let mut min_parallel = 0usize;

    match target {
        DirectTarget::Role { role, body } => {
            let (_, provider) = role_provider(&cfg, role)?;
            let bead = beads::create_bead(
                ws,
                CreateBeadInput {
                    title: format!(
                        "{role} · {}",
                        body.lines()
                            .next()
                            .unwrap_or_default()
                            .chars()
                            .take(140)
                            .collect::<String>()
                    ),
                    description: body,
                    kind: BeadKind::Task,
                    priority: 1,
                    parent_id: parent.clone(),
                    labels: vec!["convoy-handoff".into(), "convoy-direct".into(), role.into()],
                    blocked_by: vec![],
                },
            )?;
            let _ = beads::assign_bead(ws, &bead.id, Some(&provider));
            created_ids.push(bead.id);
        }
        DirectTarget::All(body) => {
            min_parallel = 3;
            let headline: String = body
                .lines()
                .next()
                .unwrap_or_default()
                .chars()
                .take(130)
                .collect();
            for role in ["orchestrator", "workhorse", "specialist"] {
                let (_, provider) = role_provider(&cfg, role)?;
                let bead = beads::create_bead(
                    ws,
                    CreateBeadInput {
                        title: format!("{role} · {headline}"),
                        description: format!(
                            "Give your perspective as {role} in this parallel roundtable. Do not edit files.\n\nUser message: {body}"
                        ),
                        kind: BeadKind::Task,
                        priority: 1,
                        parent_id: parent.clone(),
                        labels: vec![
                            "convoy-handoff".into(),
                            "convoy-direct".into(),
                            "convoy-broadcast".into(),
                            role.into(),
                        ],
                        blocked_by: vec![],
                    },
                )?;
                let _ = beads::assign_bead(ws, &bead.id, Some(&provider));
                created_ids.push(bead.id);
            }
        }
        DirectTarget::Worker {
            provider,
            role,
            bead_id,
            still_running,
            body,
        } => {
            let blocked_by = if still_running {
                vec![bead_id.clone()]
            } else {
                vec![]
            };
            let bead = beads::create_bead(
                ws,
                CreateBeadInput {
                    title: format!(
                        "Follow-up · {}",
                        body.lines()
                            .next()
                            .unwrap_or_default()
                            .chars()
                            .take(135)
                            .collect::<String>()
                    ),
                    description: body,
                    kind: BeadKind::Task,
                    priority: 1,
                    parent_id: parent.clone(),
                    labels: vec![
                        "convoy-handoff".into(),
                        "convoy-direct".into(),
                        role.clone(),
                        format!("reply-to:{bead_id}"),
                        format!("reply-provider:{provider}"),
                        format!("reply-role:{role}"),
                    ],
                    blocked_by,
                },
            )?;
            let _ = beads::assign_bead(ws, &bead.id, Some(&provider));
            created_ids.push(bead.id);
        }
        DirectTarget::Orchestrator(body) => {
            // Only serialize against an actively open/in-progress orchestrator planning
            // message in the same convoy — never block behind direct tasks or failed turns.
            let previous: Vec<String> = beads::list_beads(ws, None, None, None)?
                .into_iter()
                .filter(|b| {
                    is_chat(b)
                        && b.parent_id == parent
                        && b.status != BeadStatus::Closed
                        && !b.labels.iter().any(|l| l == "convoy-failed")
                })
                .map(|b| b.id)
                .collect();
            let queued = beads::create_bead(
                ws,
                CreateBeadInput {
                    title: body
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .chars()
                        .take(160)
                        .collect(),
                    description: body,
                    kind: BeadKind::Task,
                    priority: 1,
                    parent_id: parent.clone(),
                    labels: vec!["convoy-message".into(), "orchestrator".into()],
                    blocked_by: previous,
                },
            )?;
            created_ids.push(queued.id);
        }
    }

    // If a convoy is currently active, adopt the newly created bead(s) and wake immediately.
    let adopted = {
        let mut map = state.runs.lock().map_err(|_| "Convoy lock poisoned")?;
        if let Some(rt) = map
            .get_mut(&key)
            .filter(|rt| matches!(rt.view.status.as_str(), "running" | "paused"))
        {
            for id in &created_ids {
                rt.extra_beads.insert(id.clone());
            }
            if min_parallel > rt.max_parallel.load(Ordering::Relaxed) {
                let next_par = min_parallel.min(MAX_PARALLEL_WORKERS);
                rt.max_parallel.store(next_par, Ordering::Relaxed);
                rt.view.max_parallel = next_par;
            }
            rt.inbox_revision = rt.inbox_revision.wrapping_add(1);
            Some((
                rt.view.clone(),
                Arc::clone(&rt.wake),
                rt.include_all_ready,
                rt.view.convoy_id.clone(),
            ))
        } else {
            None
        }
    };
    emit_beads_changed(app, &req.workspace);
    if let Some((mut view, wake, include_all, scope_id)) = adopted {
        let wave_scope = if include_all {
            None
        } else {
            scope_id.as_deref()
        };
        if let Ok(waves) = dag_waves_for_workspace_with_app(app, ws, wave_scope) {
            view.waves = waves.clone();
            if let Ok(mut map) = state.runs.lock() {
                if let Some(rt) = map.get_mut(&key) {
                    rt.view.waves = waves;
                }
            }
        }
        notify_wake(&wake);
        emit_convoy_update(app, &view);
        return Ok(None);
    }

    req.convoy_id = parent;
    req.triad_routing = Some(true);
    if req.max_parallel == 0 {
        req.max_parallel = DEFAULT_PARALLEL_WORKERS;
    }
    if min_parallel > req.max_parallel {
        req.max_parallel = min_parallel;
    }
    let first_id = created_ids.first().cloned().unwrap_or_default();
    Ok(start(app, req)
        .err()
        .map(|e| format!("Message saved as {first_id}. Could not start: {e}")))
}

pub(super) fn prepare(ws: &Path, b: &Bead, prompt: &mut String) {
    let all = beads::list_beads(ws, None, None, None).unwrap_or_default();
    if is_peer(b) {
        prepare_peer(b, &all, prompt);
        return;
    }
    if is_chat(b) {
        let mut history = all
            .iter()
            .filter(|x| {
                x.id != b.id
                    && (x.status != BeadStatus::Closed || is_chat(x) || is_handoff(x))
                    && (!is_chat(x) || x.status == BeadStatus::Closed)
            })
            .collect::<Vec<_>>();
        history.sort_by_key(|x| &x.updated_at);
        let context = history
            .iter()
            .rev()
            .take(16)
            .map(|x| {
                format!(
                    "{} {:?} {:?} {}: {}",
                    x.id,
                    x.status,
                    x.assignee,
                    x.title,
                    x.close_summary
                        .as_deref()
                        .unwrap_or("")
                        .chars()
                        .take(600)
                        .collect::<String>()
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        *prompt = format!(
            r#"You are the parallel convoy orchestrator. Answer the user's message or decompose actionable work into CONCURRENT independent tasks so multiple workers execute in parallel. Do not edit files, run commands, or modify the queue yourself.
Return ONLY a JSON object like:
{{"reply":"Your concise plan","tasks":[{{"role":"workhorse","title":"Backend API","instructions":"Self-contained scope, files to own, and checks","after":[]}},{{"role":"specialist","title":"UI & assets","instructions":"Self-contained scope, files to own, and checks","after":[]}},{{"role":"workhorse","title":"Integration verify","instructions":"Verify both streams together","after":[0,1]}}]}}
Rules:
- MAXIMIZE PARALLELISM: whenever subtasks can run concurrently (different modules, backend vs UI, tests vs docs, research vs architecture), give them `"after": []` so they run simultaneously across parallel workers. Only put an index in `"after"` for a strict data/file dependency.
- Give each parallel task disjoint file ownership when possible to avoid merge conflicts.
- For pure conversation or status questions, return `"tasks": []`.
- Up to {MAX_DELEGATED_TASKS} tasks. Roles: `workhorse` (implementation/UI/tests), `specialist` (architecture/assets/3D/hard bugs/security), `orchestrator` (planning/synthesis).
- Optional `"ask":{{"to":"specialist","message":"specific question"}}` starts a public teammate Q&A.
- Include all necessary context for each fresh worker and do not duplicate active work.
Recent workspace activity (context only):
{context}
Latest user message:
{}"#,
            b.description
        );
    } else {
        for dep in b.deps.iter().filter(|d| d.kind == DepKind::Blocks) {
            if let Some(prev) = all.iter().find(|x| x.id == dep.target_id) {
                prompt.push_str(&format!(
                    "\nHandoff from {} ({}): {}",
                    prev.id,
                    prev.title,
                    prev.close_summary.as_deref().unwrap_or("No summary")
                ));
                let path = worktrees::suggest_worktree_path(ws, &prev.id);
                if path.join(".git").is_file() {
                    prompt.push_str(&format!("\nPrior changes may be unmerged. Inspect {} for context. Only modify your own working directory.",path.display()));
                }
            }
        }
        prompt.push_str(r#"
If another teammate's advice would help after this task is complete, append one final line exactly like CONVOY_ASK {"to":"specialist","message":"your self-contained question"}. Choose orchestrator, specialist or workhorse. This starts a public discussion, not a way to defer unfinished work. Omit it when unnecessary."#);
        if is_handoff(b) {
            prompt.push_str("\nReply to the user in your final summary. For questions only, do not change files.");
        }
    }
}

fn extract_plan_json(text: &str) -> Option<&str> {
    let trimmed = text.trim();
    if trimmed.starts_with('{') && trimmed.ends_with('}') {
        return Some(trimmed);
    }
    // Check inside ```json ... ``` or ``` ... ``` fences anywhere in the response.
    if let Some(fence_start) = trimmed.find("```") {
        let after_fence = &trimmed[fence_start + 3..];
        let body = after_fence
            .strip_prefix("json")
            .or_else(|| after_fence.strip_prefix("JSON"))
            .unwrap_or(after_fence);
        if let Some(fence_end) = body.find("```") {
            let candidate = body[..fence_end].trim();
            if candidate.starts_with('{') && candidate.ends_with('}') {
                return Some(candidate);
            }
        }
    }
    // Fall back to the first balanced JSON object `{ ... }` in the text.
    let start = trimmed.find('{')?;
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (offset, ch) in trimmed[start..].char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' => depth += 1,
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(&trimmed[start..start + offset + 1]);
                }
            }
            _ => {}
        }
    }
    None
}

#[derive(Deserialize)]
struct Plan {
    reply: String,
    #[serde(default)]
    tasks: Vec<Task>,
    #[serde(default)]
    ask: Option<Question>,
}
#[derive(Deserialize)]
struct Task {
    role: String,
    title: String,
    instructions: String,
    #[serde(default)]
    after: Vec<usize>,
}

pub(super) fn accept(
    ws: &Path,
    b: &Bead,
    text: String,
    cfg: &BeadsTriadConfig,
    agent: &str,
    provider: &str,
) -> Result<AcceptOutcome, String> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let output = normalized.trim();
    if is_peer(b) {
        let depth = peer_depth(b);
        let followup = output
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .and_then(|line| line.trim().strip_prefix("CONVOY_REPLY "));
        let cleaned_lines: Vec<&str> = output
            .lines()
            .map(|line| {
                line.trim_start()
                    .strip_prefix("CONVOY_REPLY ")
                    .unwrap_or(line)
            })
            .collect();
        let answer: String = cleaned_lines.join("\n").trim().chars().take(2400).collect();
        if answer.trim().is_empty() {
            return Err("Empty peer reply".into());
        }
        // An initial question and each follow-up get one automatic return.
        if depth < MAX_PEER_TURNS && (depth % 2 == 1 || followup.is_some()) {
            let to = tag(b, "peer-from:").ok_or("Missing peer sender")?;
            let recipient = tag(b, "peer-return:").ok_or("Missing return provider")?;
            let task = peer_task(b, agent, provider, to, recipient, &answer)?;
            beads::stage_handoffs(ws, &b.id, vec![task])?;
            return Ok(AcceptOutcome {
                summary: answer,
                staged_count: 1,
                handed_off_to: Some(to.to_owned()),
                waiting_peer: true,
            });
        }
        return Ok(AcceptOutcome {
            summary: answer,
            staged_count: 0,
            handed_off_to: None,
            waiting_peer: false,
        });
    }
    if !is_chat(b) {
        let mut summary = output;
        let mut staged_count = 0usize;
        let mut handed_off_to = None;
        let mut waiting_peer = false;
        if let Some(raw) = output
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .and_then(|l| l.trim().strip_prefix("CONVOY_ASK "))
        {
            let stage_result: Result<String, String> = (|| {
                let question: Question = serde_json::from_str(raw.trim())
                    .map_err(|e| format!("Invalid peer question: {e}"))?;
                let (canon_role, recipient) = role_provider(cfg, &question.to)?;
                let task = peer_task(
                    b,
                    agent,
                    provider,
                    &canon_role,
                    &recipient,
                    &question.message,
                )?;
                beads::stage_handoffs(ws, &b.id, vec![task])?;
                Ok(recipient)
            })();
            match stage_result {
                Ok(recipient) => {
                    staged_count = 1;
                    handed_off_to = Some(recipient);
                    waiting_peer = true;
                    let stripped = strip_last_nonempty_line(output);
                    summary = if stripped.is_empty() {
                        "Question posted to convoy."
                    } else {
                        stripped
                    };
                }
                Err(err) => {
                    // Never fail an already-completed coding bead due to a malformed trailing CONVOY_ASK.
                    let _ = beads::add_note(
                        ws,
                        &b.id,
                        &format!("Ignored malformed trailing CONVOY_ASK: {err}"),
                    );
                    let stripped = strip_last_nonempty_line(output);
                    if !stripped.is_empty() {
                        summary = stripped;
                    }
                }
            }
        }
        return Ok(AcceptOutcome {
            summary: summary.chars().take(2400).collect(),
            staged_count,
            handed_off_to,
            waiting_peer,
        });
    }
    let mut plan: Plan = match extract_plan_json(output) {
        Some(candidate) => serde_json::from_str(candidate)
            .map_err(|e| format!("Invalid orchestrator response: {e}. No work delegated."))?,
        None if !output.is_empty() => Plan {
            reply: output.chars().take(2400).collect(),
            tasks: Vec::new(),
            ask: None,
        },
        None => return Err("Empty orchestrator response. No work delegated.".into()),
    };
    if plan.reply.trim().is_empty() || plan.tasks.len() > MAX_DELEGATED_TASKS {
        return Err(format!(
            "Expected a reply and at most {MAX_DELEGATED_TASKS} tasks"
        ));
    }
    // The model can recommend assignments, but explicit recipients belong to the sender.
    let address = b
        .description
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let reply_to = b.labels.iter().find_map(|l| l.strip_prefix("reply-to:"));
    let pinned = b
        .labels
        .iter()
        .find_map(|l| l.strip_prefix("reply-provider:"));
    let reply_role = b.labels.iter().find_map(|l| l.strip_prefix("reply-role:"));
    let roles: Vec<&str> = match address.as_str() {
        "@all" => vec!["workhorse", "specialist"],
        "@workhorse" => vec!["workhorse"],
        "@specialist" => vec!["specialist"],
        "@orchestrator" => vec![],
        _ if pinned.is_some() => {
            let inferred = reply_role.unwrap_or_else(|| {
                pinned.map_or("workhorse", |p| {
                    beads_policy::role_for_agent(p, cfg).as_str()
                })
            });
            vec![inferred]
        }
        _ => vec![],
    };
    if !roles.is_empty() {
        plan.tasks = roles
            .iter()
            .map(|role| Task {
                title: format!("Reply · {}", b.title.chars().take(130).collect::<String>()),
                role: (*role).to_string(),
                instructions: format!(
                    "{}\nUser message: {}",
                    if address == "@all" {
                        "Give your perspective only. Do not modify files."
                    } else {
                        "Respond directly to this request. Use the preceding handoff for context."
                    },
                    b.description
                ),
                after: vec![],
            })
            .collect();
    }
    let mut tasks = Vec::new();
    let mut recipients: Vec<String> = Vec::new();
    for t in plan.tasks {
        let (canon_role, resolved_provider) = role_provider(cfg, &t.role)?;
        if t.instructions.trim().is_empty() {
            return Err("Empty handoff instructions".into());
        }
        let mut blocked_by = vec![b.id.clone()];
        if let Some(id) = reply_to {
            blocked_by.push(id.to_owned());
        }
        let target_provider = pinned.map_or(resolved_provider, str::to_owned);
        if !recipients.contains(&target_provider) {
            recipients.push(target_provider.clone());
        }
        tasks.push((
            CreateBeadInput {
                title: t.title,
                description: t.instructions,
                kind: BeadKind::Task,
                priority: 2,
                parent_id: Some(b.id.clone()),
                labels: vec!["convoy-handoff".into(), canon_role],
                blocked_by,
            },
            target_provider,
            t.after,
        ));
    }
    let mut waiting_peer = false;
    if roles.is_empty() {
        if let Some(q) = plan.ask {
            let (canon_role, ask_provider) = role_provider(cfg, &q.to)?;
            if !recipients.contains(&ask_provider) {
                recipients.push(ask_provider.clone());
            }
            if tasks.is_empty() {
                waiting_peer = true;
            }
            tasks.push(peer_task(
                b,
                agent,
                provider,
                &canon_role,
                &ask_provider,
                &q.message,
            )?);
        }
    }
    let staged_count = tasks.len();
    if !tasks.is_empty() {
        beads::stage_handoffs(ws, &b.id, tasks)?;
    }
    let handed_off_to = if recipients.is_empty() {
        None
    } else {
        Some(recipients.join(", "))
    };
    Ok(AcceptOutcome {
        summary: plan.reply,
        staged_count,
        handed_off_to,
        waiting_peer,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paused_inbox() -> (PathBuf, AppHandle, ConvoyStartRequest) {
        let ws = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&ws).unwrap();
        let app = AppHandle::new_unlocked();
        setup(&app);
        let req: ConvoyStartRequest =
            serde_json::from_value(serde_json::json!({"workspace":ws})).unwrap();
        let view:ConvoyRunView=serde_json::from_value(serde_json::json!({
            "workspace":ws,"runId":"test","provider":"muse","maxParallel":2,"isolateWorktrees":false,
            "autoClose":true,"status":"paused","startedAt":"","completedCount":0,"failedCount":0,"activeCount":0,"workers":[],"waves":[]
        })).unwrap();
        app.state::<ConvoyRunnerState>()
            .runs
            .lock()
            .unwrap()
            .insert(
                ws_key(&req.workspace),
                RunRuntime {
                    view,
                    paused: Arc::new(AtomicBool::new(true)),
                    stop: Arc::new(AtomicBool::new(false)),
                    max_parallel: Arc::new(AtomicUsize::new(4)),
                    wake: Arc::new((Mutex::new(0), Condvar::new())),
                    inbox_revision: 0,
                    extra_beads: HashSet::new(),
                    include_all_ready: true,
                    worker_cancels: HashMap::new(),
                    active_pids: HashMap::new(),
                    temp_prompt_files: HashMap::new(),
                    escalated_beads: HashMap::new(),
                },
            );
        (ws, app, req)
    }

    #[test]
    fn empty_ready_queue_with_unfinished_work_is_blocked() {
        let (ws, app, req) = paused_inbox();
        enqueue(&app, req.clone(), "Pending").unwrap();
        let bead = beads::ready_beads(&ws, 0).unwrap().pop().unwrap();
        beads::claim_bead(&ws, &bead.id, "external").unwrap();
        let state = app.state::<ConvoyRunnerState>();
        let key = ws_key(&req.workspace);
        let (paused, stop, max_par, wake) = {
            let map = state.runs.lock().unwrap();
            let rt = &map[&key];
            (
                rt.paused.clone(),
                rt.stop.clone(),
                rt.max_parallel.clone(),
                rt.wake.clone(),
            )
        };
        resume(&app, &req.workspace).unwrap();
        run_scheduler_loop(
            app.clone(),
            state.runs.clone(),
            key,
            ws.clone(),
            None,
            max_par,
            false,
            true,
            paused,
            stop,
            wake,
        );
        assert_eq!(status(&app, &req.workspace).unwrap().status, "blocked");
        std::fs::remove_dir_all(&ws).unwrap();
    }

    #[test]
    fn paused_inbox_orders_turns_and_stages_dependencies_atomically() {
        let (ws, app, req) = paused_inbox();
        assert!(enqueue(&app, req.clone(), "Build it").unwrap().is_none());
        assert_eq!(status(&app, &req.workspace).unwrap().status, "paused");
        enqueue(&app, req.clone(), "How is it going?").unwrap();
        let ready = beads::ready_beads(&ws, 0).unwrap();
        assert_eq!(ready.len(), 1);
        let b = &ready[0];
        assert_eq!(b.description, "Build it");
        let cfg = BeadsTriadConfig::default();
        let plan = r#"{"reply":"On it","tasks":[{"role":"workhorse","title":"Build","instructions":"implement"},{"role":"specialist","title":"Verify","instructions":"test","after":[0]}]}"#;
        assert!(accept(&ws, b, plan.replace("[0]", "[1]"), &cfg, "muse-w1", "muse").is_err());
        assert_eq!(beads::list_beads(&ws, None, None, None).unwrap().len(), 2);
        let reply = accept(&ws, b, plan.into(), &cfg, "muse-w1", "muse")
            .unwrap()
            .summary;
        assert!(accept(&ws, b, plan.into(), &cfg, "muse-w1", "muse").is_err());
        assert_eq!(beads::ready_beads(&ws, 0).unwrap().len(), 1);
        beads::close_bead(&ws, &b.id, Some(&reply), false).unwrap();
        let ready = beads::ready_beads(&ws, 0).unwrap();
        assert_eq!(ready.len(), 2);
        assert_eq!(ready[0].description, "How is it going?");
        assert_eq!(ready[1].assignee.as_ref(), Some(&cfg.workhorse_provider));
        beads::close_bead(&ws, &ready[1].id, Some("artifact built"), false).unwrap();
        let check = beads::ready_beads(&ws, 0)
            .unwrap()
            .into_iter()
            .find(|x| x.title == "Verify")
            .unwrap();
        assert_eq!(check.assignee.as_ref(), Some(&cfg.specialist_provider));
        let mut prompt = String::new();
        prepare(&ws, &check, &mut prompt);
        assert!(prompt.contains("artifact built"));
        stop(&app, &req.workspace).unwrap();
        assert!(enqueue(&app, req, "too late").is_err());
        std::fs::remove_dir_all(&ws).unwrap();
    }

    #[test]
    fn broadcast_queues_both_roles_even_with_empty_plan() {
        let ws = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&ws).unwrap();
        let msg = beads::create_bead(
            &ws,
            CreateBeadInput {
                title: "Thoughts?".into(),
                description: "@all Thoughts?".into(),
                kind: BeadKind::Task,
                priority: 1,
                parent_id: None,
                labels: vec!["convoy-message".into()],
                blocked_by: vec![],
            },
        )
        .unwrap();
        accept(
            &ws,
            &msg,
            r#"{"reply":"Here is my take","tasks":[]}"#.into(),
            &BeadsTriadConfig::default(),
            "muse-w1",
            "muse",
        )
        .unwrap();
        beads::close_bead(&ws, &msg.id, None, false).unwrap();
        let ready = beads::ready_beads(&ws, 0).unwrap();
        assert_eq!(ready.len(), 2);
        assert_ne!(ready[0].assignee, ready[1].assignee);
        std::fs::remove_dir_all(&ws).unwrap();
    }

    #[test]
    fn peer_exchange_is_routed_back_with_history_and_bounded() {
        let (ws, app, req) = paused_inbox();
        enqueue(&app, req, "Ask for a review").unwrap();
        let cfg = BeadsTriadConfig::default();
        let turns = [
            (
                "muse",
                "muse-w1",
                r#"{"reply":"Reviewing","tasks":[],"ask":{"to":"specialist","message":"Which tests?"}}"#,
            ),
            ("codex", "codex-w2", "Run the integration tests."),
            ("muse", "muse-w3", "Thanks.\nCONVOY_REPLY Which suite?"),
            ("codex", "codex-w4", "The queue suite."),
            ("muse", "muse-w5", "That resolves it.\nCONVOY_REPLY Extra?"),
        ];
        for (i, (provider, agent, output)) in turns.into_iter().enumerate() {
            let ready = beads::ready_beads(&ws, 0).unwrap();
            assert_eq!(ready.len(), 1);
            let b = &ready[0];
            if i > 0 {
                assert_eq!(b.assignee.as_deref(), Some(provider));
                assert_eq!(tag(b, "peer-from:"), Some(turns[i - 1].1));
                let mut prompt = String::new();
                prepare(&ws, b, &mut prompt);
                assert!(prompt.contains("Which tests?"));
                if i >= 2 {
                    assert!(prompt.contains("Run the integration tests."));
                }
            }
            beads::claim_bead(&ws, &b.id, agent).unwrap();
            let reply = accept(&ws, b, output.into(), &cfg, agent, provider)
                .unwrap()
                .summary;
            assert!(beads::ready_beads(&ws, 0).unwrap().is_empty());
            beads::close_bead(&ws, &b.id, Some(&reply), false).unwrap();
        }
        assert!(beads::ready_beads(&ws, 0).unwrap().is_empty());
        std::fs::remove_dir_all(&ws).unwrap();
    }

    #[test]
    fn ordinary_worker_can_start_a_discussion_without_a_dashboard_plan() {
        let (ws, _, _) = paused_inbox();
        let b = beads::create_bead(
            &ws,
            CreateBeadInput {
                title: "Check tests".into(),
                description: "Review".into(),
                kind: BeadKind::Task,
                priority: 2,
                parent_id: None,
                labels: vec![],
                blocked_by: vec![],
            },
        )
        .unwrap();
        let cfg = BeadsTriadConfig::default();
        let output =
            "Tests passed.\nCONVOY_ASK {\"to\":\"orchestrator\",\"message\":\"What next?\"}";
        let summary = accept(&ws, &b, output.to_owned(), &cfg, "codex-w2", "codex")
            .unwrap()
            .summary;
        assert_eq!(summary, "Tests passed.");
        beads::close_bead(&ws, &b.id, Some(&summary), false).unwrap();
        let ready = beads::ready_beads(&ws, 0).unwrap();
        assert_eq!(ready.len(), 1);
        assert_eq!(ready[0].description, "What next?");
        assert_eq!(ready[0].assignee.as_ref(), Some(&cfg.orchestrator_provider));
        assert_eq!(tag(&ready[0], "peer-return:"), Some("codex"));
        std::fs::remove_dir_all(&ws).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn codex_control_sends_prompt_and_drains_stderr_before_turn_end() {
        use std::process::{Command, Stdio};
        let script = r#"
        $ErrorActionPreference='Stop'
        [Console]::Error.WriteLine('x' * 200000)
        $init=[Console]::ReadLine() | ConvertFrom-Json
        if ($init.method -ne 'initialize') {exit 2}
        [Console]::WriteLine(('{"id":'+$init.id+',"result":{}}'))
        $null=[Console]::ReadLine()
        $open=[Console]::ReadLine() | ConvertFrom-Json
        if ($open.method -ne 'thread/start') {exit 3}
        [Console]::WriteLine(('{"id":'+$open.id+',"result":{"thread":{"id":"12345678-1234-1234-1234-123456789abc"}}}'))
        $turn=[Console]::ReadLine() | ConvertFrom-Json
        if ($turn.method -ne 'turn/start' -or $turn.params.input[0].text -ne 'dispatch test') {exit 4}
        [Console]::WriteLine(('{"id":'+$turn.id+',"result":{"turn":{"id":"t"}}}'))
        [Console]::WriteLine('{"method":"item/agentMessage/delta","params":{"threadId":"12345678-1234-1234-1234-123456789abc","turnId":"t","itemId":"i","delta":"received"}}')
        [Console]::WriteLine('{"method":"turn/completed","params":{"threadId":"12345678-1234-1234-1234-123456789abc","turn":{"id":"t","status":"completed"}}}')
        $null=[Console]::ReadLine()
        "#;
        let mut child = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let timeout = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(12));
            timeout.store(true, Ordering::Relaxed);
        });
        let result = supervise(
            &mut child,
            Provider::Codex,
            "test",
            Path::new("."),
            "dispatch test",
            RunOptions::default(),
            &cancel,
            |_, _| {},
        );
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(result, Ok("received".into()));
    }

    #[test]
    fn malformed_convoy_ask_does_not_fail_coding_bead_and_crlf_and_providers_work() {
        let (ws, _, _) = paused_inbox();
        let cfg = BeadsTriadConfig::default();

        // 1. Malformed CONVOY_ASK must NOT fail a completed coding bead
        let b1 = beads::create_bead(
            &ws,
            CreateBeadInput {
                title: "Implement parser".into(),
                description: "Fix edge case".into(),
                kind: BeadKind::Task,
                priority: 2,
                parent_id: None,
                labels: vec![],
                blocked_by: vec![],
            },
        )
        .unwrap();
        let malformed = "Implemented parser and tests pass.\r\nCONVOY_ASK {broken json";
        let out = accept(
            &ws,
            &b1,
            malformed.into(),
            &cfg,
            "antigravity-w1",
            "antigravity",
        )
        .expect("coding bead must succeed even if CONVOY_ASK is malformed");
        assert_eq!(out.summary, "Implemented parser and tests pass.");
        assert_eq!(out.staged_count, 0);

        // 2. CRLF + case-insensitive provider name ("CODEX") in CONVOY_ASK succeeds
        let b2 = beads::create_bead(
            &ws,
            CreateBeadInput {
                title: "Refactor shader".into(),
                description: "Update pipeline".into(),
                kind: BeadKind::Task,
                priority: 2,
                parent_id: None,
                labels: vec![],
                blocked_by: vec![],
            },
        )
        .unwrap();
        let crlf_ask =
            "Shader updated.\r\nCONVOY_ASK {\"to\":\"CODEX\",\"message\":\"Review WGSL layout?\"}\r\n";
        let out2 = accept(
            &ws,
            &b2,
            crlf_ask.into(),
            &cfg,
            "antigravity-w2",
            "antigravity",
        )
        .expect("CRLF + provider name should succeed");
        assert_eq!(out2.summary, "Shader updated.");
        assert_eq!(out2.staged_count, 1);
        assert_eq!(out2.handed_off_to.as_deref(), Some("codex"));
        assert!(out2.waiting_peer);
        beads::close_bead(&ws, &b2.id, Some(&out2.summary), false).unwrap();
        let ready = beads::ready_beads(&ws, 0).unwrap();
        let peer_bead = ready
            .iter()
            .find(|x| x.description == "Review WGSL layout?")
            .unwrap();
        assert_eq!(peer_bead.assignee.as_deref(), Some("codex"));

        // 3. Case-insensitive @ALL & @worker reply preserves accurate specialist role
        let (ws2, app2, req2) = paused_inbox();
        {
            let state = app2.state::<ConvoyRunnerState>();
            let mut map = state.runs.lock().unwrap();
            let rt = map.get_mut(&ws_key(&req2.workspace)).unwrap();
            rt.view.workers.push(ConvoyWorkerView {
                bead_id: "vb-spec".into(),
                title: "Design".into(),
                agent_id: "codex-w2".into(),
                provider: "codex".into(),
                role: "escalated".into(),
                branch: None,
                worktree_path: None,
                status: "running".into(),
                started_at: String::new(),
                finished_at: None,
                last_line: String::new(),
                summary: None,
                error: None,
                phase: "thinking".into(),
                last_activity_at: String::new(),
                is_silent: false,
                active_tool: None,
                active_tool_detail: None,
                route_reason: "escalated".into(),
                parent_bead_id: None,
                handoff_kind: Some("escalation".into()),
                handed_off_from: Some("antigravity-w1".into()),
                handed_off_to: None,
            });
        }
        let spec_parent = beads::create_bead(
            &ws2,
            CreateBeadInput {
                title: "Design".into(),
                description: String::new(),
                kind: BeadKind::Task,
                priority: 1,
                parent_id: None,
                labels: vec![],
                blocked_by: vec![],
            },
        )
        .unwrap();
        {
            let state = app2.state::<ConvoyRunnerState>();
            let mut map = state.runs.lock().unwrap();
            let rt = map.get_mut(&ws_key(&req2.workspace)).unwrap();
            rt.view.workers[0].bead_id = spec_parent.id.clone();
        }
        enqueue(&app2, req2.clone(), "@CODEX-W2 Check lock ordering").unwrap();
        let reply_child = beads::list_beads(&ws2, None, None, None)
            .unwrap()
            .into_iter()
            .find(is_handoff)
            .unwrap();
        assert!(reply_child
            .labels
            .iter()
            .any(|l| l == "reply-role:specialist"));
        assert!(reply_child.labels.iter().any(|l| l == "specialist"));
        assert_eq!(reply_child.assignee.as_deref(), Some("codex"));

        // Case-insensitive @ALL
        let all_msg = beads::create_bead(
            &ws2,
            CreateBeadInput {
                title: "Roundtable".into(),
                description: "@ALL What do you think?".into(),
                kind: BeadKind::Task,
                priority: 1,
                parent_id: None,
                labels: vec!["convoy-message".into()],
                blocked_by: vec![],
            },
        )
        .unwrap();
        let all_out = accept(
            &ws2,
            &all_msg,
            r#"{"reply":"Opening roundtable","tasks":[]}"#.into(),
            &cfg,
            "muse-w1",
            "muse",
        )
        .unwrap();
        assert_eq!(all_out.staged_count, 2);

        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&ws2);
    }

    #[test]
    fn normalize_workspace_key_strips_extended_prefix_and_normalizes_slashes() {
        let a = normalize_workspace_key(r"\\?\C:\Users\Dev\Repo\");
        let b = normalize_workspace_key("//?/c:/Users/Dev/Repo");
        let c = normalize_workspace_key("C:/Users/Dev/Repo/");
        #[cfg(windows)]
        {
            assert_eq!(a, "c:/users/dev/repo");
            assert_eq!(a, b);
            assert_eq!(b, c);
        }
        #[cfg(not(windows))]
        {
            assert_eq!(a, "C:/Users/Dev/Repo");
            assert_eq!(b, "c:/Users/Dev/Repo");
            assert_eq!(c, "C:/Users/Dev/Repo");
        }
    }

    #[test]
    fn direct_role_and_all_dispatch_bypass_orchestrator_and_run_in_parallel() {
        let (ws, app, req) = paused_inbox();
        enqueue(&app, req.clone(), "@workhorse Implement API endpoint").unwrap();
        enqueue(&app, req.clone(), "@specialist Design HUD shader").unwrap();
        enqueue(&app, req.clone(), "@all Review architecture").unwrap();

        let ready = beads::ready_beads(&ws, 0).unwrap();
        // 1 workhorse + 1 specialist + 3 parallel @all roles = 5 immediately ready beads!
        assert_eq!(ready.len(), 5);
        assert!(ready.iter().all(|b| !is_chat(b)));
        let cfg = BeadsTriadConfig::default();
        assert!(ready
            .iter()
            .any(|b| b.assignee.as_deref() == Some(cfg.workhorse_provider.as_str())));
        assert!(ready
            .iter()
            .any(|b| b.assignee.as_deref() == Some(cfg.specialist_provider.as_str())));
        assert!(ready
            .iter()
            .any(|b| b.assignee.as_deref() == Some(cfg.orchestrator_provider.as_str())));
        std::fs::remove_dir_all(&ws).unwrap();
    }

    #[test]
    fn orchestrator_plan_extracts_fenced_and_prose_wrapped_parallel_json() {
        let ws = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&ws).unwrap();
        let msg = beads::create_bead(
            &ws,
            CreateBeadInput {
                title: "Build feature".into(),
                description: "Build backend and UI".into(),
                kind: BeadKind::Task,
                priority: 1,
                parent_id: None,
                labels: vec!["convoy-message".into()],
                blocked_by: vec![],
            },
        )
        .unwrap();
        let wrapped = "Here is the parallel plan:\n```json\n{\"reply\":\"Launching 2 parallel streams\",\"tasks\":[{\"role\":\"workhorse\",\"title\":\"Backend\",\"instructions\":\"build api\",\"after\":[]},{\"role\":\"specialist\",\"title\":\"UI\",\"instructions\":\"build ui\",\"after\":[]}]}\n```\nGood luck!";
        let out = accept(
            &ws,
            &msg,
            wrapped.into(),
            &BeadsTriadConfig::default(),
            "muse-w1",
            "muse",
        )
        .unwrap();
        assert_eq!(out.summary, "Launching 2 parallel streams");
        assert_eq!(out.staged_count, 2);
        beads::close_bead(&ws, &msg.id, Some(&out.summary), false).unwrap();
        let ready = beads::ready_beads(&ws, 0).unwrap();
        assert_eq!(ready.len(), 2);
        std::fs::remove_dir_all(&ws).unwrap();
    }
}
