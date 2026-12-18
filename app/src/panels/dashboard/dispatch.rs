//! Native convoy channel. History comes from the workspace store, live lines from the runner.
use super::*;
use gpui_component::input::Textarea;

fn dispatch_row(
    badge: Option<&'static str>,
    author: String,
    body: String,
    tint: Hsla,
) -> AnyElement {
    v_flex()
        .w_full()
        .min_w_0()
        .gap_1()
        .pl_2()
        .border_l_2()
        .border_color(tint.opacity(0.65))
        .child(
            h_flex()
                .w_full()
                .items_center()
                .gap_1p5()
                .min_w_0()
                .when_some(badge, |row, tag| {
                    row.child(
                        div()
                            .px_1()
                            .py(px(0.5))
                            .rounded(px(3.))
                            .bg(tint.opacity(0.16))
                            .border_1()
                            .border_color(tint.opacity(0.45))
                            .font_family(MONO)
                            .text_caption()
                            .font_semibold()
                            .text_color(tint)
                            .flex_none()
                            .child(tag),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .text_color(tint)
                        .truncate()
                        .child(author),
                ),
        )
        .child(div().text_sm().text_color(c::text()).child(body))
        .into_any_element()
}

fn dispatch_worker_row(
    indicator: AnyElement,
    header: String,
    body: String,
    tint: Hsla,
    is_silent: bool,
) -> AnyElement {
    v_flex()
        .w_full()
        .min_w_0()
        .gap_1()
        .pl_2()
        .border_l_2()
        .border_color(tint.opacity(0.65))
        .child(
            h_flex()
                .w_full()
                .items_center()
                .gap_1p5()
                .min_w_0()
                .child(indicator)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .text_color(tint)
                        .truncate()
                        .child(header),
                )
                .when(is_silent, |row| {
                    row.child(
                        div()
                            .px_1()
                            .rounded(px(3.))
                            .bg(c::yellow().opacity(0.18))
                            .font_family(MONO)
                            .text_caption()
                            .font_semibold()
                            .text_color(c::yellow())
                            .flex_none()
                            .child("SILENT"),
                    )
                }),
        )
        .child(div().text_sm().text_color(c::text()).child(body))
        .into_any_element()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Speaker {
    User,
    Handoff,
    Peer,
    Escalated,
    Mail,
    Agent,
    Reply,
}

impl Speaker {
    fn badge_and_color(self) -> (Option<&'static str>, Hsla) {
        match self {
            Self::User => (None, c::accent()),
            Self::Handoff => (Some("HANDOFF"), c::purple()),
            Self::Peer => (Some("PEER"), c::accent()),
            Self::Escalated => (Some("ESCALATED"), c::red()),
            Self::Mail => (Some("MAIL"), c::yellow()),
            Self::Agent => (None, c::purple()),
            Self::Reply => (Some("REPLY"), c::green()),
        }
    }
}

#[derive(Debug)]
struct Post<'a> {
    time: &'a str,
    header: String,
    body: &'a str,
    speaker: Speaker,
}

fn has_label(b: &Value, name: &str) -> bool {
    b["labels"]
        .as_array()
        .is_some_and(|a| a.iter().any(|l| l == name))
}

fn tag<'a>(b: &'a Value, key: &str) -> Option<&'a str> {
    b["labels"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .find_map(|l| l.strip_prefix(key))
}

// A peer reply is the next queued message. Only render its author's closing
// summary separately when the conversation has ended.
fn transcript<'a>(messages: &[&'a Value], mail: &'a [Value]) -> Vec<Post<'a>> {
    let agents: HashMap<_, _> = messages
        .iter()
        .filter_map(|b| Some((b["id"].as_str()?, b["assignee"].as_str()?)))
        .collect();
    let forwarded: BTreeSet<_> = messages
        .iter()
        .filter(|b| tag(b, "peer-from:").is_some())
        .filter_map(|b| b["parent_id"].as_str())
        .collect();
    let mut posts = Vec::new();
    for &b in messages {
        let id = b["id"].as_str().unwrap_or_default();
        let user = has_label(b, "convoy-message") || has_label(b, "convoy-direct");
        let parent = b["parent_id"].as_str().unwrap_or_default();
        let sender = if user {
            "You"
        } else {
            tag(b, "peer-from:")
                .or_else(|| agents.get(parent).copied())
                .unwrap_or("Orchestrator")
        };
        let target = tag(b, "peer-to:")
            .or_else(|| b["assignee"].as_str())
            .unwrap_or(if user { "orchestrator" } else { "queue" });
        let state = match b["status"].as_str() {
            Some("open") => "queued",
            Some("in_progress") => "working",
            Some("closed") => "done",
            _ => "blocked",
        };
        let speaker = if user {
            Speaker::User
        } else if has_label(b, "escalated") {
            Speaker::Escalated
        } else if has_label(b, "convoy-peer") || tag(b, "peer-from:").is_some() {
            Speaker::Peer
        } else if has_label(b, "convoy-handoff") {
            Speaker::Handoff
        } else {
            Speaker::Agent
        };
        let created = b["created_at"].as_str().unwrap_or_default();
        posts.push(Post {
            time: created,
            header: format!("{sender} → {target}  ·  {id}  ·  {state}"),
            body: b["description"]
                .as_str()
                .filter(|s| !s.is_empty())
                .or_else(|| b["title"].as_str())
                .unwrap_or_default(),
            speaker,
        });
        if let Some(reply) = b["close_summary"]
            .as_str()
            .filter(|_| !forwarded.contains(id) || tag(b, "peer-from:").is_none())
        {
            let author = b["assignee"].as_str().unwrap_or(target);
            let to = if user { "You" } else { "team" };
            posts.push(Post {
                time: b["closed_at"].as_str().unwrap_or(created),
                header: format!("{author} → {to}  ·  {id}"),
                body: reply,
                speaker: Speaker::Reply,
            });
        }
    }
    for m in mail {
        if let (Some(id), Some(from), Some(to), Some(body)) = (
            m["bead_id"].as_str(),
            m["from"].as_str(),
            m["to"].as_str(),
            m["body"].as_str(),
        ) {
            posts.push(Post {
                time: m["created_at"].as_str().unwrap_or_default(),
                header: format!("{from} → {to}  ·  {id}"),
                body,
                speaker: Speaker::Mail,
            });
        }
    }
    posts.sort_by_key(|p| p.time);
    posts
}

/// Explains why worker slots are idle while a convoy is running, so a serial
/// dependency chain or a serial run configuration is visible at a glance.
fn idle_slot_reason(run: &backend::ConvoyRunView) -> Option<String> {
    if run.status != "running" {
        return None;
    }
    let idle = run.max_parallel.saturating_sub(run.active_count);
    if idle == 0 {
        return None;
    }
    let nodes: Vec<_> = run.waves.iter().flat_map(|w| &w.nodes).collect();
    let closed = |id: &String| nodes.iter().any(|p| &p.id == id && p.status == "closed");
    let open: Vec<_> = nodes.iter().filter(|n| n.status == "open").collect();
    let waiting = open
        .iter()
        .filter(|n| !n.blockers.iter().all(closed))
        .count();
    let ready = open.len() - waiting;
    if waiting == 0 || ready > 0 {
        return None;
    }
    let mut reason = format!(
        "{idle} of {} slots idle: {waiting} task{} waiting on dependencies.",
        run.max_parallel,
        if waiting == 1 { "" } else { "s" }
    );
    if !run.isolate_worktrees && run.max_parallel <= 1 {
        reason.push_str(" Serial shared-workspace mode; turn Worktrees ON to run in parallel.");
    } else {
        reason.push_str(" Plan has a serial chain; fan out independent tasks to use them.");
    }
    Some(reason)
}

impl Workspace {
    pub(super) fn dispatch_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let hub = &self.beads_hub;
        let beads_live = self.beads_live_activity();
        let run = hub.convoy_run.as_ref();
        let status = run.map_or("standby", |r| r.status.as_str());
        let live = beads_live.convoy_running;
        let tint = match status {
            "failed" | "queue error" => c::red(),
            "blocked" | "paused" | "stopping" => c::yellow(),
            "completed" => c::green(),
            _ => c::accent(),
        };
        let mut feed = v_flex()
            .id("convoy-transcript")
            .w_full()
            .max_h(px(235.))
            .overflow_y_scroll()
            .gap_3()
            .pr_2();
        let mut messages = hub
            .snapshot
            .as_ref()
            .and_then(|s| s["beads"].as_array())
            .into_iter()
            .flatten()
            .filter(|b| {
                b["labels"].as_array().is_some_and(|a| {
                    a.iter().any(|l| {
                        l == "convoy-message"
                            || l == "convoy-handoff"
                            || l == "convoy-peer"
                            || l == "escalated"
                    })
                })
            })
            .collect::<Vec<_>>();
        messages.sort_by_key(|b| b["created_at"].as_str());
        let mail = hub
            .snapshot
            .as_ref()
            .and_then(|s| s["mail"].as_array())
            .map(Vec::as_slice)
            .unwrap_or_default();
        let posts = transcript(&messages, mail);
        if posts.is_empty() {
            feed = feed.child(dispatch_row(
                None,
                "Orchestrator".into(),
                "Ask the team a question or describe the next mission. Agent discussions and replies appear here.".into(),
                c::purple(),
            ));
        }
        let pending = messages
            .iter()
            .rev()
            .find(|b| b["status"] == "open")
            .and_then(|b| b["parent_id"].as_str())
            .map(str::to_owned);
        for post in posts.into_iter().rev().take(100) {
            let (badge, color) = post.speaker.badge_and_color();
            feed = feed.child(dispatch_row(badge, post.header, post.body.into(), color));
        }
        let mut roster = v_flex()
            .id("convoy-telemetry")
            .flex_1()
            .min_w_0()
            .max_h(px(235.))
            .overflow_y_scroll()
            .gap_2();
        if let Some(r) = run {
            let nodes = r.waves.iter().flat_map(|w| &w.nodes).collect::<Vec<_>>();
            let queued = nodes.iter().filter(|n| n.status == "open").count();
            let mut summary = format!(
                "{} active   ·   {queued} open   ·   {} done   ·   {} failed",
                r.active_count, r.completed_count, r.failed_count
            );
            if r.handed_off_count > 0 {
                summary.push_str(&format!("   ·   {} handoff", r.handed_off_count));
            }
            if r.escalated_count > 0 {
                summary.push_str(&format!("   ·   {} escalated", r.escalated_count));
            }
            roster = roster.child(div().text_xs().text_color(tint).child(summary));
            if let Some(reason) = idle_slot_reason(r) {
                roster = roster.child(div().text_xs().text_color(c::yellow()).child(reason));
            }
            let mut workers = r.workers.iter().rev().collect::<Vec<_>>();
            workers.sort_by_key(|w| w.status != "running");
            for (idx, w) in workers.into_iter().take(12).enumerate() {
                let is_running = matches!(w.status.as_str(), "running" | "spawning");
                let is_silent = is_running && (w.is_silent || w.phase == "silent_warn");
                let color = match w.status.as_str() {
                    "failed" => c::red(),
                    "done" => c::green(),
                    _ if w.phase == "escalated" => c::red(),
                    _ if is_silent => c::yellow(),
                    _ => c::accent(),
                };
                let indicator: AnyElement = if is_silent {
                    dot(c::yellow()).into_any_element()
                } else if is_running && live {
                    pulse_dot(("dispatch-worker-dot", idx), c::green()).into_any_element()
                } else {
                    dot(color).into_any_element()
                };
                let phase = if !w.phase.trim().is_empty() {
                    w.phase.trim()
                } else {
                    w.status.as_str()
                };
                let mut header = format!("{}  ·  {}  ·  {}", w.agent_id, w.role, phase);
                if let Some(tool) = w
                    .active_tool
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    header.push_str(&format!("  ·  {tool}"));
                }
                if is_running {
                    if let Some(elapsed) = format_elapsed_rfc3339(&w.started_at) {
                        header.push_str(&format!("  ·  {elapsed}"));
                    }
                }
                if let Some(to) = w
                    .handed_off_to
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    header.push_str(&format!("  →  {to}"));
                }
                roster = roster.child(dispatch_worker_row(
                    indicator,
                    header,
                    format!(
                        "{}\n{}",
                        w.title,
                        w.error
                            .as_ref()
                            .or(w.summary.as_ref())
                            .unwrap_or(&w.last_line)
                            .chars()
                            .take(240)
                            .collect::<String>()
                    ),
                    color,
                    is_silent,
                ));
            }
            for n in nodes
                .iter()
                .filter(|n| matches!(n.status.as_str(), "open" | "blocked"))
                .take(24)
            {
                let waiting = n
                    .blockers
                    .iter()
                    .filter(|id| !nodes.iter().any(|p| p.id == **id && p.status == "closed"))
                    .cloned()
                    .collect::<Vec<_>>();
                let label = if waiting.is_empty() {
                    n.status.clone()
                } else {
                    format!("waiting for {}", waiting.join(", "))
                };
                roster = roster.child(dispatch_row(
                    None,
                    format!("{}  ·  {label}", n.routed_provider),
                    n.title.clone(),
                    c::text_muted(),
                ));
            }
        } else {
            let cfg = &hub.policy.config;
            roster = roster.child(dispatch_row(
                None,
                "Triad routing".into(),
                format!(
                    "Orchestrator   {}\nWorkhorse   {}\nSpecialist   {}",
                    cfg.orchestrator_provider, cfg.workhorse_provider, cfg.specialist_provider
                ),
                c::purple(),
            ));
        }
        let mut targets = h_flex().gap_2().flex_wrap();
        let workers = run
            .into_iter()
            .filter(|_| live || status == "paused")
            .flat_map(|r| r.workers.iter())
            .filter(|w| w.status == "running")
            .map(|w| (Some(w.agent_id.clone()), Some(w)));
        let choices: [(Option<String>, Option<&backend::ConvoyWorkerView>); 4] = [
            (None, None),
            (Some("workhorse".to_owned()), None),
            (Some("specialist".to_owned()), None),
            (Some("all".to_owned()), None),
        ];
        for (i, (target, worker_opt)) in choices.into_iter().chain(workers).enumerate() {
            let selected = hub.dispatch_target == target;
            let mut pill = h_flex()
                .id(("dispatch-target", i))
                .items_center()
                .gap_1p5()
                .cursor_pointer()
                .rounded_md()
                .px_2()
                .py_1()
                .text_xs()
                .bg(if selected {
                    c::purple().opacity(0.18)
                } else {
                    c::element()
                })
                .text_color(if selected {
                    c::purple()
                } else {
                    c::text_muted()
                });
            if let Some(w) = worker_opt {
                let is_silent = w.is_silent || w.phase == "silent_warn";
                let indicator: AnyElement = if is_silent || !live {
                    dot(c::yellow()).into_any_element()
                } else {
                    pulse_dot(("dispatch-target-dot", i), c::green()).into_any_element()
                };
                pill = pill.child(indicator).child(format!("@{}", w.agent_id));
                let phase_or_tool = w
                    .active_tool
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        let p = w.phase.trim();
                        (!p.is_empty()).then_some(p)
                    });
                let elapsed = format_elapsed_rfc3339(&w.started_at);
                let meta = match (phase_or_tool, elapsed) {
                    (Some(pt), Some(el)) => Some(format!("{pt} · {el}")),
                    (Some(pt), None) => Some(pt.to_owned()),
                    (None, Some(el)) => Some(el),
                    (None, None) => None,
                };
                if let Some(meta) = meta {
                    pill = pill.child(
                        div()
                            .font_family(MONO)
                            .text_caption()
                            .text_color(if is_silent {
                                c::yellow()
                            } else {
                                c::text_subtle()
                            })
                            .child(meta),
                    );
                }
            } else {
                pill = pill.child(format!("@{}", target.as_deref().unwrap_or("orchestrator")));
            }
            targets = targets.child(pill.on_click(cx.listener(move |this, _, _, cx| {
                this.beads_hub.dispatch_target = target.clone();
                cx.notify();
            })));
        }
        let header_badges = h_flex()
            .items_center()
            .gap_1p5()
            .when(beads_live.unread_mail > 0, |row| {
                row.child(
                    h_flex()
                        .id("dispatch-unread-mail")
                        .items_center()
                        .gap_1()
                        .px_2()
                        .py(px(2.))
                        .chamfer_badge()
                        .border_1()
                        .border_color(c::yellow().opacity(0.45))
                        .bg(c::yellow().opacity(0.14))
                        .text_caption()
                        .font_semibold()
                        .text_color(c::yellow())
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| this.open_view(ViewKind::Beads, cx)))
                        .child(dot(c::yellow()))
                        .child(format!("{} mail", beads_live.unread_mail)),
                )
            })
            .child(hud_badge("dispatch-state", status.to_owned(), tint, live));
        let mut panel = HudPanel::new("Convoy channel")
            .kicker("Mission control")
            .accent(tint)
            .icon(IconName::Cpu)
            .badge(header_badges)
            .child(motion::busy_line("dispatch-convoy-busy", live, tint))
            .child(
                h_flex()
                    .items_start()
                    .w_full()
                    .gap_3()
                    .child(div().w(relative(0.59)).min_w_0().child(feed))
                    .child(roster),
            )
            .child(targets)
            .child(div().text_xs().text_color(c::text_muted()).child(match hub.dispatch_target.as_deref(){
                Some("all")=>"Runs Orchestrator, Workhorse & Specialist simultaneously in parallel (read-only roundtable).",
                Some("workhorse")=>"Dispatches directly to Workhorse right now — skips the orchestrator queue.",
                Some("specialist")=>"Dispatches directly to Specialist right now — skips the orchestrator queue.",
                Some(id) if id.contains("-w")=>"Queues a direct follow-up with this worker's provider.",
                _ if status=="paused"=>"Messages stay queued until you resume.",
                _=>"Enter to send · Orchestrator fans out independent tasks in parallel across workers."
            }))
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Textarea::new(&hub.dispatch_input)),
                    )
                    .child(
                        HudButton::new("dispatch-send", "Send")
                            .icon(IconName::ArrowRight)
                            .accent(c::purple())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.send_dispatch(window, cx)),
                            )
                            .build(),
                    ),
            );
        let par_display = run
            .filter(|_| live || status == "paused")
            .map(|r| r.max_parallel)
            .unwrap_or(hub.convoy_parallel);
        panel = panel
            .footer_action(
                HudButton::new("dispatch-par-cycle", format!("{par_display}× Parallel"))
                    .compact()
                    .accent(c::accent())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.cycle_convoy_parallel(cx);
                    }))
                    .build(),
            )
            .footer_action(
                HudButton::new(
                    "dispatch-wt-toggle",
                    if hub.convoy_isolate_worktrees {
                        "Worktrees: ON"
                    } else {
                        "Worktrees: OFF"
                    },
                )
                .compact()
                .accent(if hub.convoy_isolate_worktrees {
                    c::green()
                } else {
                    c::text_muted()
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.beads_hub.convoy_isolate_worktrees =
                        !this.beads_hub.convoy_isolate_worktrees;
                    cx.notify();
                }))
                .build(),
            );
        let ready_count = hub
            .snapshot
            .as_ref()
            .and_then(|s| s["prime"]["counts"]["ready"].as_u64())
            .unwrap_or(0);
        if ready_count > 0 {
            panel = panel.footer_action(
                HudButton::new("dispatch-run-ready", "Run Ready Queue")
                    .compact()
                    .accent(c::green())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dispatch_beads_to_convoy(Vec::new(), cx);
                    }))
                    .build(),
            );
        }
        if live || status == "paused" {
            for action in [if live { "Pause" } else { "Resume" }, "Stop"] {
                panel = panel.footer_action(
                    HudButton::new(action, action)
                        .compact()
                        .accent(if action == "Stop" {
                            c::red()
                        } else {
                            c::accent()
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(app) = this.app_handle() {
                                let ws = this.workspace_path();
                                let result = match action {
                                    "Pause" => backend::beads_convoy_pause(&app, &ws),
                                    "Resume" => backend::beads_convoy_resume(&app, &ws),
                                    _ => backend::beads_convoy_stop(&app, &ws),
                                };
                                match result {
                                    Ok(view) => {
                                        this.beads_hub.convoy_run = Some(view);
                                        this.sync_beads_elapsed_ticker(cx);
                                    }
                                    Err(e) => this.beads_hub.last_error = Some(e),
                                }
                                cx.notify();
                            }
                        }))
                        .build(),
                );
            }
        }
        if !matches!(status, "running" | "paused" | "stopping") {
            let scope = run
                .filter(|_| matches!(status, "stopped" | "failed" | "blocked" | "queue error"))
                .and_then(|r| r.convoy_id.clone())
                .or(pending);
            if let Some(id) = scope {
                panel = panel.footer_action(
                    HudButton::new("dispatch-retry", format!("Retry {id}"))
                        .compact()
                        .accent(c::accent())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.start_autonomous_convoy(Some(id.clone()), cx)
                        }))
                        .build(),
                );
            }
        }
        if let Some(error) = &hub.last_error {
            panel = panel.child(div().text_color(c::red()).text_sm().child(error.clone()));
        }
        h_flex().w_full().child(panel.build()).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{transcript, Speaker};
    use serde_json::json;

    #[test]
    fn dashboard_shows_each_peer_message_once_in_post_order() {
        let question = json!({"id":"q","labels":["convoy-peer","peer-from:muse-w1","peer-to:specialist"],"description":"Can you check?","assignee":"codex-w2","created_at":"01","closed_at":"03","close_summary":"Looks good"});
        let answer = json!({"id":"a","parent_id":"q","labels":["convoy-peer","peer-from:codex-w2","peer-to:muse-w1"],"description":"Looks good","assignee":"muse-w3","created_at":"03","closed_at":"04","close_summary":"Thanks"});
        let mail = [
            json!({"bead_id":"q","from":"router","to":"codex","body":"Assigned","created_at":"02"}),
        ];
        let posts = transcript(&[&answer, &question], &mail);
        assert_eq!(
            posts.iter().map(|p| p.body).collect::<Vec<_>>(),
            ["Can you check?", "Assigned", "Looks good", "Thanks"]
        );
        assert!(posts[0].header.starts_with("muse-w1 → specialist"));
        assert_eq!(posts[0].speaker, Speaker::Peer);
        assert_eq!(posts[1].speaker, Speaker::Mail);
        assert!(posts[2].header.starts_with("codex-w2 → muse-w1"));
        assert_eq!(posts[2].speaker, Speaker::Peer);
        assert_eq!(posts[3].speaker, Speaker::Reply);
    }

    #[test]
    fn dispatch_transcript_classifies_handoff_peer_escalated_and_mail_speakers() {
        let handoff = json!({"id":"h1","labels":["convoy-handoff"],"description":"Delegated work","assignee":"antigravity","created_at":"01"});
        let peer = json!({"id":"p1","labels":["convoy-peer","peer-from:agy-w1","peer-to:codex"],"description":"Review diff","assignee":"codex","created_at":"02"});
        let escalated = json!({"id":"e1","labels":["convoy-handoff","escalated"],"description":"Build failed twice","assignee":"codex","created_at":"03"});
        let mail = [
            json!({"bead_id":"e1","from":"workhorse","to":"codex","body":"Escalated note","created_at":"04"}),
        ];
        let posts = transcript(&[&handoff, &peer, &escalated], &mail);
        assert_eq!(
            posts.iter().map(|p| p.speaker).collect::<Vec<_>>(),
            [
                Speaker::Handoff,
                Speaker::Peer,
                Speaker::Escalated,
                Speaker::Mail
            ]
        );
    }
}
