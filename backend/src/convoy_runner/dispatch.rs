//! Durable dashboard messages and validated, dependency-ordered handoffs.
use super::*;
use beads::CreateBeadInput;

pub(super) fn is_chat(b: &Bead) -> bool {
    b.labels.iter().any(|l| l == "convoy-message")
}
pub(super) fn is_handoff(b: &Bead) -> bool {
    b.labels.iter().any(|l| l == "convoy-handoff")
}

const MAX_PEER_TURNS: usize = 4;

fn tag<'a>(b: &'a Bead, key: &str) -> Option<&'a str> {
    b.labels.iter().find_map(|l| l.strip_prefix(key))
}
pub(super) fn is_peer(b: &Bead) -> bool {
    b.labels.iter().any(|l| l == "convoy-peer")
}

fn peer_depth(b: &Bead) -> usize {
    tag(b, "peer-turn:")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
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

fn role_provider<'a>(cfg: &'a BeadsTriadConfig, role: &str) -> Result<&'a str, String> {
    match role {
        "workhorse" => Ok(&cfg.workhorse_provider),
        "specialist" => Ok(&cfg.specialist_provider),
        "orchestrator" => Ok(&cfg.orchestrator_provider),
        _ => Err("Unknown convoy recipient".into()),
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
    let state = app.state::<ConvoyRunnerState>();
    let mut map = state.runs.lock().map_err(|_| "Convoy lock poisoned")?;
    let active = map
        .get_mut(&ws_key(&req.workspace))
        .filter(|rt| matches!(rt.view.status.as_str(), "running" | "paused" | "stopping"));
    if active
        .as_ref()
        .is_some_and(|rt| rt.view.status == "stopping")
    {
        return Err("Convoy is stopping. Send again once stopped.".into());
    }
    let mut labels = vec!["convoy-message".to_owned(), "orchestrator".to_owned()];
    if let Some(target) = message
        .split_whitespace()
        .next()
        .and_then(|s| s.strip_prefix('@'))
    {
        if let Some(worker) = active
            .as_ref()
            .and_then(|rt| rt.view.workers.iter().find(|w| w.agent_id == target))
        {
            labels.push(format!("reply-to:{}", worker.bead_id));
            labels.push(format!("reply-provider:{}", worker.provider));
        } else if target.contains("-w")
            && target
                .rsplit_once("-w")
                .is_some_and(|(_, n)| n.parse::<usize>().is_ok())
        {
            return Err("This worker is no longer in the convoy. Select a role instead.".into());
        }
    }
    let parent = match active.as_ref() {
        Some(rt) => rt.view.convoy_id.clone(),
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
    let previous = beads::list_beads(ws, None, None, None)?
        .into_iter()
        .filter(|b| is_chat(b) && b.parent_id == parent && b.status != BeadStatus::Closed)
        .map(|b| b.id)
        .collect();
    let queued = beads::create_bead(
        ws,
        CreateBeadInput {
            title: message.lines().next().unwrap().chars().take(160).collect(),
            description: message.into(),
            kind: BeadKind::Task,
            priority: 1,
            parent_id: parent.clone(),
            labels,
            blocked_by: previous,
        },
    )?;
    if let Some(rt) = active {
        rt.inbox_revision += 1;
        rt.view.waves =
            dag_waves_for_workspace_with_app(app, ws, parent.as_deref()).unwrap_or_default();
        emit_convoy_update(app, &rt.view);
        return Ok(None);
    }
    drop(map);
    req.convoy_id = parent;
    req.triad_routing = Some(true);
    Ok(start(app, req)
        .err()
        .map(|e| format!("Message saved as {}. Could not start: {e}", queued.id)))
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
            r#"You are the convoy orchestrator. Answer the latest user message or delegate actionable work. Do not edit files, execute tasks, or modify the queue yourself. Return only a JSON object like {{"reply":"Your answer or plan","tasks":[{{"role":"workhorse","title":"Short title","instructions":"Detailed scope and checks","after":[]}}]}}. For conversation use an empty tasks array. To request advice from one teammate you may also include an optional "ask":{{"to":"specialist","message":"your specific question"}}. Their reply returns to you in the public channel. Up to 8 tasks. Roles: workhorse, specialist, orchestrator. For @workhorse, @specialist, @all and named workers, acknowledge with no tasks. The queue forwards the request automatically. @all is a read-only roundtable, give your own answer too. after contains zero-based indices of earlier tasks to wait for. Include all necessary context for each fresh worker. Do not duplicate existing work.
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

#[derive(Deserialize)]
struct Plan {
    reply: String,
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
) -> Result<String, String> {
    let output = text.trim();
    if is_peer(b) {
        let depth = peer_depth(b);
        let followup = output
            .lines()
            .last()
            .and_then(|line| line.strip_prefix("CONVOY_REPLY "));
        let answer = output
            .replace("\nCONVOY_REPLY ", "\n")
            .trim_start_matches("CONVOY_REPLY ")
            .chars()
            .take(2400)
            .collect::<String>();
        if answer.trim().is_empty() {
            return Err("Empty peer reply".into());
        }
        // An initial question and each follow-up get one automatic return.
        if depth < MAX_PEER_TURNS && (depth % 2 == 1 || followup.is_some()) {
            let to = tag(b, "peer-from:").ok_or("Missing peer sender")?;
            let recipient = tag(b, "peer-return:").ok_or("Missing return provider")?;
            let task = peer_task(b, agent, provider, to, recipient, &answer)?;
            beads::stage_handoffs(ws, &b.id, vec![task])?;
        }
        return Ok(answer);
    }
    if !is_chat(b) {
        let mut summary = output;
        if let Some(raw) = output
            .lines()
            .last()
            .and_then(|l| l.strip_prefix("CONVOY_ASK "))
        {
            let question: Question =
                serde_json::from_str(raw).map_err(|e| format!("Invalid peer question: {e}"))?;
            let recipient = role_provider(cfg, &question.to)?;
            let task = peer_task(
                b,
                agent,
                provider,
                &question.to,
                recipient,
                &question.message,
            )?;
            beads::stage_handoffs(ws, &b.id, vec![task])?;
            summary = output
                .rsplit_once('\n')
                .map_or("Question posted to convoy.", |(body, _)| body.trim());
        }
        return Ok(summary.chars().take(2400).collect());
    }
    let raw = text
        .trim()
        .trim_start_matches("\x60\x60\x60json")
        .trim_matches('\x60')
        .trim();
    let mut plan: Plan = serde_json::from_str(raw)
        .map_err(|e| format!("Invalid orchestrator response: {e}. No work delegated."))?;
    if plan.reply.trim().is_empty() || plan.tasks.len() > 8 {
        return Err("Expected a reply and at most 8 tasks".into());
    }
    // The model can recommend assignments, but explicit recipients belong to the sender.
    let address = b.description.split_whitespace().next().unwrap_or_default();
    let reply_to = b.labels.iter().find_map(|l| l.strip_prefix("reply-to:"));
    let pinned = b
        .labels
        .iter()
        .find_map(|l| l.strip_prefix("reply-provider:"));
    let roles: &[&str] = match address {
        "@all" => &["workhorse", "specialist"],
        "@workhorse" => &["workhorse"],
        "@specialist" => &["specialist"],
        _ if pinned.is_some() => &["workhorse"],
        _ => &[],
    };
    if !roles.is_empty() {
        plan.tasks = roles
            .iter()
            .map(|role| Task {
                title: format!("Reply · {}", b.title.chars().take(130).collect::<String>()),
                role: role.to_string(),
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
    for t in plan.tasks {
        let provider = role_provider(cfg, &t.role)?;
        if t.instructions.trim().is_empty() {
            return Err("Empty handoff instructions".into());
        }
        let mut blocked_by = vec![b.id.clone()];
        if let Some(id) = reply_to {
            blocked_by.push(id.to_owned());
        }
        tasks.push((
            CreateBeadInput {
                title: t.title,
                description: t.instructions,
                kind: BeadKind::Task,
                priority: 2,
                parent_id: Some(b.id.clone()),
                labels: vec!["convoy-handoff".into(), t.role],
                blocked_by,
            },
            pinned.unwrap_or(provider).to_owned(),
            t.after,
        ));
    }
    if roles.is_empty() {
        if let Some(q) = plan.ask {
            tasks.push(peer_task(
                b,
                agent,
                provider,
                &q.to,
                role_provider(cfg, &q.to)?,
                &q.message,
            )?);
        }
    }
    if !tasks.is_empty() {
        beads::stage_handoffs(ws, &b.id, tasks)?;
    }
    Ok(plan.reply)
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
                    inbox_revision: 0,
                    worker_cancels: HashMap::new(),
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
        let (paused, stop) = {
            let map = state.runs.lock().unwrap();
            (map[&key].paused.clone(), map[&key].stop.clone())
        };
        resume(&app, &req.workspace).unwrap();
        run_scheduler_loop(
            app.clone(),
            state.runs.clone(),
            key,
            ws.clone(),
            None,
            1,
            false,
            true,
            paused,
            stop,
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
        let reply = accept(&ws, b, plan.into(), &cfg, "muse-w1", "muse").unwrap();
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
            let reply = accept(&ws, b, output.into(), &cfg, agent, provider).unwrap();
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
        let summary = accept(&ws, &b, output.to_owned(), &cfg, "codex-w2", "codex").unwrap();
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
}
