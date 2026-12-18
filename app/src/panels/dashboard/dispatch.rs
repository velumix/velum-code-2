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

/// Execution state of one task in the live plan graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NodeState {
    Done,
    Running,
    Ready,
    Waiting,
}

impl NodeState {
    fn color(self) -> Hsla {
        match self {
            Self::Done => c::green(),
            Self::Running => c::accent(),
            Self::Ready => c::text(),
            Self::Waiting => c::text_subtle(),
        }
    }
}

#[derive(Debug)]
struct GraphNode<'a> {
    id: &'a str,
    title: &'a str,
    state: NodeState,
    /// Blockers that have not closed yet.
    waiting_on: Vec<&'a str>,
}

#[derive(Debug)]
struct GraphColumn<'a> {
    wave: usize,
    nodes: Vec<GraphNode<'a>>,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct GraphStats {
    pending: usize,
    widest: usize,
    critical_path: usize,
    ready: usize,
    waiting: usize,
}

impl GraphStats {
    fn is_serial_chain(&self) -> bool {
        self.pending >= 3 && self.widest <= 1
    }
}

/// Classifies every planned task by wave. Blockers outside the convoy scope are
/// treated as satisfied, matching how the runner only waits on in-scope work it
/// can see closing.
fn task_graph(run: &backend::ConvoyRunView) -> (Vec<GraphColumn<'_>>, GraphStats) {
    let all = || run.waves.iter().flat_map(|w| &w.nodes);
    let known: BTreeSet<&str> = all().map(|n| n.id.as_str()).collect();
    let closed: BTreeSet<&str> = all()
        .filter(|n| n.status == "closed")
        .map(|n| n.id.as_str())
        .collect();
    let mut stats = GraphStats::default();
    let columns: Vec<GraphColumn<'_>> = run
        .waves
        .iter()
        .map(|w| GraphColumn {
            wave: w.wave,
            nodes: w
                .nodes
                .iter()
                .map(|n| {
                    let waiting_on: Vec<&str> = n
                        .blockers
                        .iter()
                        .map(String::as_str)
                        .filter(|b| known.contains(b) && !closed.contains(b))
                        .collect();
                    let state = match n.status.as_str() {
                        "closed" => NodeState::Done,
                        "in_progress" => NodeState::Running,
                        _ if waiting_on.is_empty() => NodeState::Ready,
                        _ => NodeState::Waiting,
                    };
                    GraphNode {
                        id: &n.id,
                        title: &n.title,
                        state,
                        waiting_on,
                    }
                })
                .collect(),
        })
        .collect();
    for col in &columns {
        let pending = col
            .nodes
            .iter()
            .filter(|n| n.state != NodeState::Done)
            .count();
        if pending > 0 {
            stats.pending += pending;
            stats.widest = stats.widest.max(pending);
            stats.critical_path += 1;
        }
        for n in &col.nodes {
            match n.state {
                NodeState::Ready => stats.ready += 1,
                NodeState::Waiting => stats.waiting += 1,
                _ => {}
            }
        }
    }
    (columns, stats)
}

#[derive(Debug)]
enum Lane<'a> {
    Busy(&'a backend::ConvoyWorkerView),
    Idle(String),
}

/// Why free worker slots have nothing to do right now.
fn idle_lane_reason(run: &backend::ConvoyRunView, columns: &[GraphColumn<'_>]) -> String {
    match run.status.as_str() {
        "running" => {}
        "paused" => return "Paused".into(),
        "stopping" => return "Stopping".into(),
        other => return format!("Convoy {other}"),
    }
    if columns
        .iter()
        .flat_map(|c| &c.nodes)
        .any(|n| n.state == NodeState::Ready)
    {
        return "Starting next ready task…".into();
    }
    let mut blockers: Vec<&str> = Vec::new();
    for n in columns.iter().flat_map(|c| &c.nodes) {
        if n.state == NodeState::Waiting {
            for b in &n.waiting_on {
                if !blockers.contains(b) {
                    blockers.push(b);
                }
            }
        }
    }
    match blockers.len() {
        0 => "Queue empty".into(),
        1..=3 => format!("Waiting on {}", blockers.join(", ")),
        n => format!("Waiting on {} and {} more", blockers[..3].join(", "), n - 3),
    }
}

/// One lane per configured worker slot: busy workers first, then idle slots
/// annotated with the reason they are idle.
fn slot_lanes<'a>(run: &'a backend::ConvoyRunView, columns: &[GraphColumn<'_>]) -> Vec<Lane<'a>> {
    let busy: Vec<&backend::ConvoyWorkerView> = run
        .workers
        .iter()
        .filter(|w| matches!(w.status.as_str(), "running" | "spawning"))
        .collect();
    let idle = run.max_parallel.saturating_sub(busy.len());
    let reason = idle_lane_reason(run, columns);
    busy.into_iter()
        .map(Lane::Busy)
        .chain(std::iter::repeat_with(|| Lane::Idle(reason.clone())).take(idle))
        .collect()
}

/// Headline warning when slots idle because the plan or run config is serial.
fn idle_slot_reason(run: &backend::ConvoyRunView, stats: &GraphStats) -> Option<String> {
    let idle = run.max_parallel.saturating_sub(run.active_count);
    if run.status != "running" || idle == 0 || stats.waiting == 0 || stats.ready > 0 {
        return None;
    }
    Some(if !run.isolate_worktrees && run.max_parallel <= 1 {
        "Serial shared-workspace mode. Turn Worktrees ON to run tasks in parallel.".to_owned()
    } else {
        format!(
            "{idle} of {} slots idle: every remaining task waits on another. Fan out independent tasks to use them.",
            run.max_parallel
        )
    })
}

fn section_label(label: &'static str, detail: Option<String>) -> AnyElement {
    h_flex()
        .w_full()
        .items_center()
        .gap_2()
        .child(
            div()
                .font_family(MONO)
                .text_caption()
                .font_semibold()
                .text_color(c::text_subtle())
                .child(label),
        )
        .when_some(detail, |row, d| {
            row.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_caption()
                    .text_color(c::text_muted())
                    .child(d),
            )
        })
        .into_any_element()
}

fn stat_block(label: &'static str, value: usize, color: Hsla) -> AnyElement {
    v_flex()
        .items_end()
        .flex_none()
        .min_w(px(52.))
        .child(
            div()
                .text_size(px(18.))
                .font_semibold()
                .text_color(color)
                .child(value.to_string()),
        )
        .child(
            div()
                .text_caption()
                .text_color(c::text_subtle())
                .child(label),
        )
        .into_any_element()
}

fn lane_row(idx: usize, lane: &Lane<'_>, live: bool) -> AnyElement {
    let frame = |color: Hsla| {
        h_flex()
            .w_full()
            .min_w_0()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .rounded(px(4.))
            .border_l_2()
            .border_color(color)
            .bg(color.opacity(0.07))
    };
    match lane {
        Lane::Busy(w) => {
            let silent = w.is_silent || w.phase == "silent_warn";
            let color = if w.phase == "escalated" {
                c::red()
            } else if silent {
                c::yellow()
            } else {
                c::accent()
            };
            let indicator: AnyElement = if silent || !live {
                dot(color).into_any_element()
            } else {
                pulse_dot(("convoy-lane-dot", idx), c::green()).into_any_element()
            };
            let activity = match (
                w.active_tool
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty()),
                w.active_tool_detail
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty()),
            ) {
                (Some(tool), Some(detail)) => format!("{tool}: {detail}"),
                (Some(tool), None) => tool.to_owned(),
                _ if !w.last_line.trim().is_empty() => w.last_line.trim().to_owned(),
                _ => w.phase.clone(),
            };
            frame(color)
                .child(indicator)
                .child(
                    v_flex()
                        .w(px(118.))
                        .flex_none()
                        .child(
                            div()
                                .font_family(MONO)
                                .text_xs()
                                .text_color(color)
                                .truncate()
                                .child(w.agent_id.clone()),
                        )
                        .child(
                            div()
                                .text_caption()
                                .text_color(c::text_subtle())
                                .truncate()
                                .child(format!("{} · {}", w.role, w.bead_id)),
                        ),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_sm()
                                .text_color(c::text())
                                .truncate()
                                .child(w.title.clone()),
                        )
                        .child(
                            div()
                                .text_caption()
                                .text_color(if silent { c::yellow() } else { c::text_muted() })
                                .truncate()
                                .child(if silent {
                                    format!("Silent · {activity}")
                                } else {
                                    activity
                                }),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .font_family(MONO)
                        .text_caption()
                        .text_color(c::text_subtle())
                        .child(format_elapsed_rfc3339(&w.started_at).unwrap_or_default()),
                )
                .into_any_element()
        }
        Lane::Idle(reason) => frame(c::border())
            .child(dot(c::text_subtle()))
            .child(
                div()
                    .w(px(118.))
                    .flex_none()
                    .font_family(MONO)
                    .text_xs()
                    .text_color(c::text_subtle())
                    .child(format!("slot {}", idx + 1)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(c::text_muted())
                    .child(format!("Idle · {reason}")),
            )
            .into_any_element(),
    }
}

fn graph_view(columns: &[GraphColumn<'_>], live: bool) -> AnyElement {
    const MAX_PER_WAVE: usize = 8;
    let mut row = h_flex()
        .id("convoy-plan-graph")
        .w_full()
        .items_start()
        .gap_2()
        .pb_1()
        .overflow_x_scroll();
    for (ci, col) in columns.iter().enumerate() {
        let done = col
            .nodes
            .iter()
            .filter(|n| n.state == NodeState::Done)
            .count();
        let mut column = v_flex().w(px(184.)).flex_none().gap_1().child(
            div()
                .font_family(MONO)
                .text_caption()
                .text_color(c::text_subtle())
                .child(format!("WAVE {}  ·  {done}/{}", col.wave, col.nodes.len())),
        );
        for (ni, n) in col.nodes.iter().take(MAX_PER_WAVE).enumerate() {
            let color = n.state.color();
            let indicator: AnyElement = if n.state == NodeState::Running && live {
                pulse_dot(("convoy-graph-dot", ci * 100 + ni), color).into_any_element()
            } else {
                dot(color).into_any_element()
            };
            column = column.child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .gap_1p5()
                    .px_1p5()
                    .py(px(3.))
                    .rounded(px(3.))
                    .border_1()
                    .border_color(color.opacity(0.35))
                    .bg(color.opacity(if n.state == NodeState::Waiting {
                        0.03
                    } else {
                        0.09
                    }))
                    .child(indicator)
                    .child(
                        div()
                            .flex_none()
                            .font_family(MONO)
                            .text_caption()
                            .text_color(color)
                            .child(n.id.to_owned()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_caption()
                            .text_color(if n.state == NodeState::Done {
                                c::text_subtle()
                            } else {
                                c::text_muted()
                            })
                            .child(n.title.to_owned()),
                    ),
            );
        }
        if col.nodes.len() > MAX_PER_WAVE {
            column = column.child(
                div()
                    .text_caption()
                    .text_color(c::text_subtle())
                    .child(format!("+{} more", col.nodes.len() - MAX_PER_WAVE)),
            );
        }
        if ci > 0 {
            row = row.child(
                div()
                    .pt(px(18.))
                    .flex_none()
                    .text_caption()
                    .text_color(c::text_subtle())
                    .child("→"),
            );
        }
        row = row.child(column);
    }
    row.into_any_element()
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
            .max_h(px(200.))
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
        let mut overview = v_flex().w_full().gap_3();
        if let Some(r) = run {
            let (columns, stats) = task_graph(r);
            let lanes = slot_lanes(r, &columns);
            let busy = lanes.iter().filter(|l| matches!(l, Lane::Busy(_))).count();
            let slots = lanes.len().max(1);
            let mut counters = format!("{} done", r.completed_count);
            if r.failed_count > 0 {
                counters.push_str(&format!("  ·  {} failed", r.failed_count));
            }
            if r.handed_off_count > 0 {
                counters.push_str(&format!("  ·  {} handoff", r.handed_off_count));
            }
            if r.escalated_count > 0 {
                counters.push_str(&format!("  ·  {} escalated", r.escalated_count));
            }
            overview = overview.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_4()
                    .child(
                        v_flex()
                            .flex_none()
                            .child(
                                div()
                                    .text_size(px(26.))
                                    .font_semibold()
                                    .text_color(tint)
                                    .child(format!("{busy}/{slots}")),
                            )
                            .child(
                                div()
                                    .text_caption()
                                    .text_color(c::text_subtle())
                                    .child("workers busy"),
                            ),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(hud_gauge_bar_animated(
                                ElementId::Name(format!("convoy-util-{busy}-{slots}").into()),
                                busy as f32 / slots as f32,
                                slots.min(16) as u8,
                                tint,
                                px(8.),
                            ))
                            .child(
                                div()
                                    .text_caption()
                                    .text_color(c::text_muted())
                                    .truncate()
                                    .child(counters),
                            ),
                    )
                    .child(stat_block("ready", stats.ready, c::text()))
                    .child(stat_block("waiting", stats.waiting, c::text_muted()))
                    .child(stat_block(
                        "failed",
                        r.failed_count,
                        if r.failed_count > 0 {
                            c::red()
                        } else {
                            c::text_subtle()
                        },
                    )),
            );
            if let Some(reason) = idle_slot_reason(r, &stats) {
                overview = overview.child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_1p5()
                        .px_2()
                        .py_1()
                        .rounded(px(4.))
                        .bg(c::yellow().opacity(0.12))
                        .child(dot(c::yellow()))
                        .child(div().text_xs().text_color(c::yellow()).child(reason)),
                );
            }
            let mut lane_list = v_flex().w_full().gap_1();
            for (idx, lane) in lanes.iter().enumerate() {
                lane_list = lane_list.child(lane_row(idx, lane, live));
            }
            overview = overview
                .child(
                    v_flex()
                        .w_full()
                        .gap_1p5()
                        .child(section_label("WORKERS", None))
                        .child(lane_list),
                )
                .when(!columns.is_empty(), |o| {
                    let detail = format!(
                        "{} waves on the critical path  ·  widest {}  ·  {} pending{}",
                        stats.critical_path,
                        stats.widest,
                        stats.pending,
                        if stats.is_serial_chain() {
                            "  ·  serial chain"
                        } else {
                            ""
                        }
                    );
                    o.child(
                        v_flex()
                            .w_full()
                            .gap_1p5()
                            .child(section_label("PLAN", Some(detail)))
                            .child(graph_view(&columns, live)),
                    )
                });
        } else {
            let cfg = &hub.policy.config;
            overview = overview.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_4()
                    .child(
                        div()
                            .text_size(px(20.))
                            .font_semibold()
                            .text_color(c::text_muted())
                            .child("Standby"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(c::text_muted())
                            .child(format!(
                                "Orchestrator {}  ·  Workhorse {}  ·  Specialist {}  ·  {}× parallel",
                                cfg.orchestrator_provider,
                                cfg.workhorse_provider,
                                cfg.specialist_provider,
                                hub.convoy_parallel
                            )),
                    ),
            );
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
            .child(overview)
            .child(
                v_flex()
                    .w_full()
                    .gap_1p5()
                    .child(section_label("CHANNEL", None))
                    .child(feed),
            )
            .child(targets)
            .child(div().text_xs().text_color(c::text_muted()).children(
                match hub.dispatch_target.as_deref() {
                    Some("all") => Some(
                        "Orchestrator, Workhorse and Specialist answer in parallel (read-only).",
                    ),
                    Some("workhorse") => {
                        Some("Goes straight to Workhorse, skipping the orchestrator.")
                    }
                    Some("specialist") => {
                        Some("Goes straight to Specialist, skipping the orchestrator.")
                    }
                    Some(id) if id.contains("-w") => {
                        Some("Queues a direct follow-up for this worker.")
                    }
                    _ if status == "paused" => Some("Messages stay queued until you resume."),
                    _ => None,
                },
            ))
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
    use super::{idle_slot_reason, slot_lanes, task_graph, transcript, Lane, NodeState, Speaker};
    use crate::backend;
    use serde_json::json;

    fn node(id: &str, status: &str, blockers: &[&str]) -> serde_json::Value {
        json!({"id": id, "title": format!("Task {id}"), "status": status, "kind": "task",
               "priority": 2, "assignee": null, "blockers": blockers})
    }

    fn run(
        max_parallel: usize,
        waves: serde_json::Value,
        workers: serde_json::Value,
    ) -> backend::ConvoyRunView {
        serde_json::from_value(json!({
            "runId": "r", "workspace": "ws", "convoyId": null, "provider": "antigravity",
            "maxParallel": max_parallel, "isolateWorktrees": true, "autoClose": true,
            "status": "running", "startedAt": "", "finishedAt": null, "completedCount": 1,
            "failedCount": 0, "activeCount": workers.as_array().map_or(0, Vec::len),
            "workers": workers, "waves": waves
        }))
        .unwrap()
    }

    fn worker(agent: &str, bead: &str) -> serde_json::Value {
        json!({"beadId": bead, "title": format!("Task {bead}"), "agentId": agent,
               "provider": "antigravity", "branch": null, "worktreePath": null,
               "status": "running", "startedAt": "", "finishedAt": null, "lastLine": "",
               "summary": null, "error": null})
    }

    #[test]
    fn serial_chain_shows_busy_lane_and_idle_lanes_waiting_on_blockers() {
        let waves = json!([
            {"wave": 1, "nodes": [node("vb-1", "closed", &[])]},
            {"wave": 2, "nodes": [node("vb-2", "in_progress", &["vb-1"])]},
            {"wave": 3, "nodes": [node("vb-3", "open", &["vb-2"])]},
            {"wave": 4, "nodes": [node("vb-4", "open", &["vb-3"])]},
        ]);
        let r = run(4, waves, json!([worker("antigravity-w2", "vb-2")]));
        let (columns, stats) = task_graph(&r);
        assert_eq!(columns[0].nodes[0].state, NodeState::Done);
        assert_eq!(columns[1].nodes[0].state, NodeState::Running);
        assert_eq!(columns[2].nodes[0].state, NodeState::Waiting);
        assert_eq!(columns[2].nodes[0].waiting_on, ["vb-2"]);
        assert_eq!(
            (stats.pending, stats.widest, stats.critical_path),
            (3, 1, 3)
        );
        assert!(stats.is_serial_chain());

        let lanes = slot_lanes(&r, &columns);
        assert_eq!(lanes.len(), 4);
        assert!(matches!(lanes[0], Lane::Busy(w) if w.agent_id == "antigravity-w2"));
        assert!(matches!(&lanes[1], Lane::Idle(reason) if reason == "Waiting on vb-2, vb-3"));
        assert!(idle_slot_reason(&r, &stats)
            .unwrap()
            .starts_with("3 of 4 slots idle"));
    }

    #[test]
    fn fan_out_with_ready_work_has_no_idle_warning() {
        let waves = json!([
            {"wave": 1, "nodes": [node("vb-1", "closed", &[])]},
            {"wave": 2, "nodes": [node("vb-2", "in_progress", &["vb-1"]),
                                  node("vb-3", "open", &["vb-1"]),
                                  node("vb-4", "open", &["vb-1", "vb-outside-scope"])]},
        ]);
        let r = run(2, waves, json!([worker("antigravity-w1", "vb-2")]));
        let (columns, stats) = task_graph(&r);
        // Blockers outside the convoy scope do not hold tasks back.
        assert_eq!(columns[1].nodes[2].state, NodeState::Ready);
        assert_eq!((stats.ready, stats.waiting, stats.widest), (2, 0, 3));
        assert!(!stats.is_serial_chain());
        let lanes = slot_lanes(&r, &columns);
        assert!(matches!(&lanes[1], Lane::Idle(reason) if reason.starts_with("Starting next")));
        assert!(idle_slot_reason(&r, &stats).is_none());
    }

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
