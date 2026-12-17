//! Native convoy channel. History comes from the workspace store, live lines from the runner.
use super::*;
use gpui_component::input::Textarea;

fn dispatch_row(author: String, body: String, tint: Hsla) -> AnyElement {
    v_flex()
        .w_full()
        .min_w_0()
        .gap_1()
        .pl_2()
        .border_l_2()
        .border_color(tint.opacity(0.65))
        .child(div().text_xs().text_color(tint).child(author))
        .child(div().text_sm().text_color(c::text()).child(body))
        .into_any_element()
}

#[derive(Debug, PartialEq)]
enum Speaker {
    User,
    Agent,
    Reply,
}

#[derive(Debug)]
struct Post<'a> {
    time: &'a str,
    header: String,
    body: &'a str,
    speaker: Speaker,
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
        let user = b["labels"]
            .as_array()
            .is_some_and(|a| a.iter().any(|l| l == "convoy-message"));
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
        let created = b["created_at"].as_str().unwrap_or_default();
        posts.push(Post {
            time: created,
            header: format!("{sender} → {target}  ·  {id}  ·  {state}"),
            body: b["description"]
                .as_str()
                .filter(|s| !s.is_empty())
                .or_else(|| b["title"].as_str())
                .unwrap_or_default(),
            speaker: if user { Speaker::User } else { Speaker::Agent },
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
                header: format!("{from} → {to}  ·  {id}  ·  mail"),
                body,
                speaker: Speaker::Agent,
            });
        }
    }
    posts.sort_by_key(|p| p.time);
    posts
}

impl Workspace {
    pub(super) fn dispatch_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let hub = &self.beads_hub;
        let run = hub.convoy_run.as_ref();
        let status = run.map_or("standby", |r| r.status.as_str());
        let live = status == "running";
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
                    a.iter()
                        .any(|l| l == "convoy-message" || l == "convoy-handoff")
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
            feed=feed.child(dispatch_row("Orchestrator".into(),
                "Ask the team a question or describe the next mission. Agent discussions and replies appear here.".into(),
                c::purple()));
        }
        let pending = messages
            .iter()
            .rev()
            .find(|b| b["status"] == "open")
            .and_then(|b| b["parent_id"].as_str())
            .map(str::to_owned);
        for post in posts.into_iter().rev().take(100) {
            let color = match post.speaker {
                Speaker::User => c::accent(),
                Speaker::Agent => c::purple(),
                Speaker::Reply => c::green(),
            };
            feed = feed.child(dispatch_row(post.header, post.body.into(), color));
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
            roster = roster.child(div().text_xs().text_color(tint).child(format!(
                "{} active   ·   {queued} open   ·   {} done   ·   {} failed",
                r.active_count, r.completed_count, r.failed_count
            )));
            let mut workers = r.workers.iter().rev().collect::<Vec<_>>();
            workers.sort_by_key(|w| w.status != "running");
            for w in workers.into_iter().take(12) {
                let color = match w.status.as_str() {
                    "failed" => c::red(),
                    "done" => c::green(),
                    _ => c::accent(),
                };
                roster = roster.child(dispatch_row(
                    format!("{}  ·  {}  ·  {}", w.agent_id, w.role, w.status),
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
                    format!("{}  ·  {label}", n.routed_provider),
                    n.title.clone(),
                    c::text_muted(),
                ));
            }
        } else {
            let cfg = &hub.policy.config;
            roster = roster.child(dispatch_row(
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
            .map(|w| Some(w.agent_id.clone()));
        let choices = [
            None,
            Some("workhorse".to_owned()),
            Some("specialist".to_owned()),
            Some("all".to_owned()),
        ];
        for (i, target) in choices.into_iter().chain(workers).enumerate() {
            let selected = hub.dispatch_target == target;
            targets = targets.child(
                div()
                    .id(("dispatch-target", i))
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
                    })
                    .child(format!("@{}", target.as_deref().unwrap_or("orchestrator")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.beads_hub.dispatch_target = target.clone();
                        cx.notify();
                    })),
            );
        }
        let mut panel = HudPanel::new("Convoy channel")
            .kicker("Mission control")
            .accent(tint)
            .icon(IconName::Cpu)
            .badge(hud_badge("dispatch-state", status.to_owned(), tint, live))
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
                Some("all")=>"Ask all three roles for feedback. No edits requested.",
                Some(id) if id.contains("-w")=>"Queues a follow-up with this provider after its task finishes.",
                _ if status=="paused"=>"Messages stay queued until you resume.",
                _=>"Enter to send · Shift+Enter for a new line · Delegated tasks can edit files."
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
                                    Ok(view) => this.beads_hub.convoy_run = Some(view),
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
    use super::transcript;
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
        assert!(posts[2].header.starts_with("codex-w2 → muse-w1"));
    }
}
