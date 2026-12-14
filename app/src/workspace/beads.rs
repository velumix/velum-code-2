//! Native GPUI Velum Beads & Gas Town Mission Control (`ViewKind::Beads`).
//!
//! 100% pure Rust (zero Go/Dolt): renders the Git-backed `.beads/beads.jsonl`
//! dependency graph, Ready queue, Convoys/Molecules, Gas Town GUPP agent hooks,
//! persistent agent mail/roster, and `.beads/memory.jsonl` directly inside
//! Velum Code 2 with 1-click Agent Dock dispatch.

use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Textarea, TextareaState},
    v_flex, Icon, IconName, Sizable as _, StyledExt as _,
};
use serde_json::Value;

use crate::backend;
use crate::{palette as c, Notification, ViewKind, Workspace, MONO};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BeadsFilter {
    Ready,
    All,
    InProgress,
    Closed,
}

impl BeadsFilter {
    const ALL: [Self; 4] = [Self::Ready, Self::All, Self::InProgress, Self::Closed];

    fn label(self) -> &'static str {
        match self {
            Self::Ready => "Ready",
            Self::All => "All",
            Self::InProgress => "In Progress",
            Self::Closed => "Closed",
        }
    }
}

pub(crate) struct BeadsHubState {
    pub snapshot: Option<Value>,
    pub filter: BeadsFilter,
    pub last_error: Option<String>,
    pub new_title_input: Entity<TextareaState>,
    pub mem_key_input: Entity<TextareaState>,
    pub mem_fact_input: Entity<TextareaState>,
}

impl BeadsHubState {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let new_title_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 1)
                .placeholder("New bead title (e.g. Add OAuth token refresh)…")
        });
        let mem_key_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 1)
                .placeholder("Memory key (e.g. db-schema)…")
        });
        let mem_fact_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 2)
                .placeholder("Durable architectural fact to remember across sessions…")
        });
        Self {
            snapshot: None,
            filter: BeadsFilter::Ready,
            last_error: None,
            new_title_input,
            mem_key_input,
            mem_fact_input,
        }
    }
}

impl Workspace {
    pub(crate) fn open_beads_view(&mut self, cx: &mut Context<Self>) {
        self.refresh_beads_hub(cx);
    }

    pub(crate) fn beads_badge(&self) -> Option<String> {
        let snap = self.beads_hub.snapshot.as_ref()?;
        let ready = snap["prime"]["counts"]["ready"].as_u64().unwrap_or(0);
        if ready > 0 {
            Some(ready.to_string())
        } else {
            None
        }
    }

    pub(crate) fn refresh_beads_hub(&mut self, cx: &mut Context<Self>) {
        let ws = self.workspace_path();
        match backend::beads_snapshot(&ws) {
            Ok(snap) => {
                self.beads_hub.snapshot = Some(snap);
                self.beads_hub.last_error = None;
            }
            Err(err) => {
                self.beads_hub.last_error = Some(err);
            }
        }
        cx.notify();
    }

    fn beads_notify(&mut self, text: impl Into<String>, error: bool, cx: &mut Context<Self>) {
        let msg = text.into();
        if error {
            self.beads_hub.last_error = Some(msg.clone());
        } else {
            self.beads_hub.last_error = None;
        }
        self.notifications.push(Notification {
            tab: None,
            text: msg,
            error,
        });
        cx.notify();
    }

    fn beads_init_workspace(&mut self, cx: &mut Context<Self>) {
        let ws = self.workspace_path();
        match backend::beads_init(&ws, Some("vb")) {
            Ok(_) => {
                self.refresh_beads_hub(cx);
                self.beads_notify(
                    "Initialized pure-Rust Velum Beads (.beads/beads.jsonl + SQLite FTS5).",
                    false,
                    cx,
                );
            }
            Err(e) => self.beads_notify(e, true, cx),
        }
    }

    fn beads_create_from_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = self
            .beads_hub
            .new_title_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if title.is_empty() {
            return;
        }
        let ws = self.workspace_path();
        match backend::beads_create(&ws, &title, "task", 1, "") {
            Ok(created) => {
                let id = created["id"].as_str().unwrap_or("bead").to_string();
                self.beads_hub
                    .new_title_input
                    .update(cx, |s, cx| s.set_value("", window, cx));
                self.refresh_beads_hub(cx);
                self.beads_notify(format!("Created bead `{id}`: {title}"), false, cx);
            }
            Err(e) => self.beads_notify(e, true, cx),
        }
    }

    fn beads_remember_from_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key = self
            .beads_hub
            .mem_key_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let fact = self
            .beads_hub
            .mem_fact_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if key.is_empty() || fact.is_empty() {
            self.beads_notify("Enter both a memory key and fact.", true, cx);
            return;
        }
        let ws = self.workspace_path();
        match backend::beads_remember(&ws, &key, &fact) {
            Ok(_) => {
                self.beads_hub
                    .mem_key_input
                    .update(cx, |s, cx| s.set_value("", window, cx));
                self.beads_hub
                    .mem_fact_input
                    .update(cx, |s, cx| s.set_value("", window, cx));
                self.refresh_beads_hub(cx);
                self.beads_notify(format!("Saved durable memory `{key}`."), false, cx);
            }
            Err(e) => self.beads_notify(e, true, cx),
        }
    }

    fn beads_pour_builtin(&mut self, template: &str, cx: &mut Context<Self>) {
        let ws = self.workspace_path();
        let label = format!("Molecule: {template}");
        match backend::beads_pour_molecule(&ws, template, &label) {
            Ok(res) => {
                let id = res["molecule_id"].as_str().unwrap_or("mol").to_string();
                let n = res["steps_created"].as_u64().unwrap_or(0);
                self.refresh_beads_hub(cx);
                self.beads_notify(
                    format!("Poured `{template}` molecule `{id}` ({n} linked steps)."),
                    false,
                    cx,
                );
            }
            Err(e) => self.beads_notify(e, true, cx),
        }
    }

    fn beads_dispatch_to_agent(
        &mut self,
        id: String,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ws = self.workspace_path();
        let _ = backend::beads_claim(&ws, &id, "velum-agent");
        self.refresh_beads_hub(cx);
        if self.view != ViewKind::Chat {
            self.agent_dock_open = true;
        }
        let prompt = format!(
            "Execute Velum Bead `{id}`: {title}\n\n\
             Inspect it via `beads_ready(action=\"show\", id=\"{id}\")`, complete the work, \
             verify tests, and close it with `beads_manage(action=\"close\", id=\"{id}\", summary=\"...\")`."
        );
        self.composer.update(cx, |s, cx| {
            s.set_value(prompt, window, cx);
            s.focus(window, cx);
        });
        self.beads_notify(
            format!("Claimed `{id}` and loaded prompt into Agent Dock."),
            false,
            cx,
        );
    }

    pub(crate) fn beads_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let snap = self.beads_hub.snapshot.as_ref();
        let initialized = snap
            .and_then(|s| s["prime"]["initialized"].as_bool())
            .unwrap_or(false);
        let total = snap
            .and_then(|s| s["prime"]["counts"]["total"].as_u64())
            .unwrap_or(0);
        let ready_count = snap
            .and_then(|s| s["prime"]["counts"]["ready"].as_u64())
            .unwrap_or(0);
        let in_prog = snap
            .and_then(|s| s["prime"]["counts"]["in_progress"].as_u64())
            .unwrap_or(0);
        let closed_count = snap
            .and_then(|s| s["prime"]["counts"]["closed"].as_u64())
            .unwrap_or(0);

        let header = h_flex()
            .h(px(40.))
            .flex_none()
            .px_3()
            .gap_2()
            .bg(c::surface())
            .border_b_1()
            .border_color(c::border())
            .text_xs()
            .child(
                Icon::new(IconName::CircleCheck)
                    .xsmall()
                    .text_color(c::green()),
            )
            .child(
                div()
                    .font_semibold()
                    .text_color(c::text())
                    .child("Velum Beads · Rust Gas Town"),
            )
            .child(
                h_flex()
                    .gap_1()
                    .px_2()
                    .py_0p5()
                    .rounded_md()
                    .bg(c::element())
                    .child(
                        div()
                            .size(px(6.))
                            .rounded_full()
                            .bg(if initialized {
                                c::green()
                            } else {
                                c::yellow()
                            }),
                    )
                    .child(
                        div()
                            .text_color(if initialized {
                                c::green()
                            } else {
                                c::yellow()
                            })
                            .child(if initialized {
                                format!(
                                    "{ready_count} ready · {in_prog} active · {closed_count}/{total} done"
                                )
                            } else {
                                "Not initialized".to_string()
                            }),
                    ),
            )
            .child(div().flex_1())
            .when(!initialized, |d| {
                d.child(
                    Button::new("beads-init-btn")
                        .primary()
                        .xsmall()
                        .label("Init .beads")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.beads_init_workspace(cx);
                        })),
                )
            })
            .child(
                Button::new("beads-mol-feat")
                    .ghost()
                    .xsmall()
                    .label("+ Feature Mol")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.beads_pour_builtin("feature-delivery", cx);
                    })),
            )
            .child(
                Button::new("beads-mol-bug")
                    .ghost()
                    .xsmall()
                    .label("+ Bugfix Mol")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.beads_pour_builtin("bugfix-triage", cx);
                    })),
            )
            .child(
                Button::new("beads-sync-btn")
                    .ghost()
                    .xsmall()
                    .label("Sync")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let ws = this.workspace_path();
                        match backend::beads_sync(&ws) {
                            Ok(v) => {
                                let d = v["duplicates_merged"].as_u64().unwrap_or(0);
                                this.refresh_beads_hub(cx);
                                this.beads_notify(
                                    format!("Reconciled .beads/beads.jsonl ({d} dup merged) & rebuilt FTS5."),
                                    false,
                                    cx,
                                );
                            }
                            Err(e) => this.beads_notify(e, true, cx),
                        }
                    })),
            )
            .child(
                Button::new("beads-compact-btn")
                    .ghost()
                    .xsmall()
                    .label("Compact")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let ws = this.workspace_path();
                        match backend::beads_compact(&ws) {
                            Ok(v) => {
                                let n = v["compacted_beads"].as_u64().unwrap_or(0);
                                this.refresh_beads_hub(cx);
                                this.beads_notify(
                                    format!("Compacted {n} closed bead(s)."),
                                    false,
                                    cx,
                                );
                            }
                            Err(e) => this.beads_notify(e, true, cx),
                        }
                    })),
            )
            .child(
                Button::new("beads-refresh-btn")
                    .ghost()
                    .xsmall()
                    .icon(IconName::RefreshCw)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.refresh_beads_hub(cx);
                    })),
            );

        let items: Vec<Value> = match self.beads_hub.filter {
            BeadsFilter::Ready => snap
                .and_then(|s| s["ready"].as_array())
                .cloned()
                .unwrap_or_default(),
            BeadsFilter::All => snap
                .and_then(|s| s["beads"].as_array())
                .cloned()
                .unwrap_or_default(),
            BeadsFilter::InProgress => snap
                .and_then(|s| s["beads"].as_array())
                .map(|arr| {
                    arr.iter()
                        .filter(|b| b["status"].as_str() == Some("in_progress"))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default(),
            BeadsFilter::Closed => snap
                .and_then(|s| s["beads"].as_array())
                .map(|arr| {
                    arr.iter()
                        .filter(|b| b["status"].as_str() == Some("closed"))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default(),
        };

        let filter_bar = h_flex()
            .gap_1()
            .children(BeadsFilter::ALL.into_iter().map(|f| {
                let active = self.beads_hub.filter == f;
                Button::new(SharedString::from(format!("beads-filter-{}", f.label())))
                    .xsmall()
                    .map(|b| if active { b.primary() } else { b.ghost() })
                    .label(f.label())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.beads_hub.filter = f;
                        cx.notify();
                    }))
            }));

        let left_col = v_flex()
            .flex_1()
            .min_w(px(340.))
            .h_full()
            .p_3()
            .gap_2()
            .border_r_1()
            .border_color(c::border())
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .child(Textarea::new(&self.beads_hub.new_title_input)),
                    )
                    .child(
                        Button::new("beads-create-btn")
                            .primary()
                            .small()
                            .label("+ Bead")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.beads_create_from_input(window, cx);
                            })),
                    ),
            )
            .child(filter_bar)
            .when_some(self.beads_hub.last_error.clone(), |d, err| {
                d.child(
                    div()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .bg(c::element())
                        .text_xs()
                        .text_color(c::red())
                        .child(err),
                )
            })
            .child(
                v_flex()
                    .id("beads-list-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    .gap_2()
                    .when(items.is_empty(), |d| {
                        d.child(
                            div()
                                .p_4()
                                .rounded_md()
                                .bg(c::surface())
                                .border_1()
                                .border_color(c::border())
                                .text_xs()
                                .text_color(c::text_muted())
                                .child(
                                    "No beads in this view. Create a bead above or click '+ Feature Mol' / '+ Bugfix Mol' to pour a connected Gas Town workflow.",
                                ),
                        )
                    })
                    .children(items.into_iter().enumerate().map(|(idx, b)| {
                        let id = b["id"].as_str().unwrap_or("").to_string();
                        let title = b["title"].as_str().unwrap_or("(untitled)").to_string();
                        let kind = b["kind"].as_str().unwrap_or("task").to_string();
                        let status = b["status"].as_str().unwrap_or("open").to_string();
                        let prio = b["priority"].as_u64().unwrap_or(2);
                        let assignee = b["assignee"].as_str().map(str::to_string);
                        let deps_n = b["deps"].as_array().map(Vec::len).unwrap_or(0);
                        let is_closed = status == "closed";
                        let is_wisp = kind == "wisp";
                        let prio_color = match prio {
                            0 => c::red(),
                            1 => c::yellow(),
                            _ => c::accent(),
                        };
                        let id_run = id.clone();
                        let title_run = title.clone();
                        let id_done = id.clone();
                        let id_reopen = id.clone();

                        v_flex()
                            .p_2p5()
                            .gap_1p5()
                            .rounded_md()
                            .bg(c::surface())
                            .border_1()
                            .border_color(c::border())
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .items_center()
                                    .text_xs()
                                    .child(
                                        div()
                                            .font_family(MONO)
                                            .font_semibold()
                                            .text_color(c::accent())
                                            .child(id.clone()),
                                    )
                                    .child(
                                        div()
                                            .px_1p5()
                                            .rounded_sm()
                                            .bg(c::element())
                                            .text_color(prio_color)
                                            .child(format!("P{prio}")),
                                    )
                                    .child(
                                        div()
                                            .px_1p5()
                                            .rounded_sm()
                                            .bg(c::element())
                                            .text_color(c::purple())
                                            .child(kind),
                                    )
                                    .child(
                                        div()
                                            .px_1p5()
                                            .rounded_sm()
                                            .bg(c::element())
                                            .text_color(if is_closed {
                                                c::green()
                                            } else if status == "in_progress" {
                                                c::yellow()
                                            } else {
                                                c::text_muted()
                                            })
                                            .child(status),
                                    )
                                    .when_some(assignee, |d, a| {
                                        d.child(
                                            div()
                                                .text_color(c::text_muted())
                                                .child(format!("@{a}")),
                                        )
                                    })
                                    .when(deps_n > 0, |d| {
                                        d.child(
                                            div()
                                                .text_color(c::text_muted())
                                                .child(format!("{deps_n} dep")),
                                        )
                                    })
                                    .child(div().flex_1())
                                    .when(!is_closed, |d| {
                                        d.child(
                                            Button::new(SharedString::from(format!(
                                                "bead-run-{idx}"
                                            )))
                                            .primary()
                                            .xsmall()
                                            .label("Run in Agent")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.beads_dispatch_to_agent(
                                                    id_run.clone(),
                                                    title_run.clone(),
                                                    window,
                                                    cx,
                                                );
                                            })),
                                        )
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "bead-done-{idx}"
                                            )))
                                            .ghost()
                                            .xsmall()
                                            .label(if is_wisp { "Burn" } else { "Close" })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let ws = this.workspace_path();
                                                match backend::beads_close(
                                                    &ws,
                                                    &id_done,
                                                    Some("Closed from GPUI Beads"),
                                                    is_wisp,
                                                ) {
                                                    Ok(_) => this.refresh_beads_hub(cx),
                                                    Err(e) => this.beads_notify(e, true, cx),
                                                }
                                            })),
                                        )
                                    })
                                    .when(is_closed, |d| {
                                        d.child(
                                            Button::new(SharedString::from(format!(
                                                "bead-reopen-{idx}"
                                            )))
                                            .ghost()
                                            .xsmall()
                                            .label("Reopen")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let ws = this.workspace_path();
                                                match backend::beads_reopen(&ws, &id_reopen) {
                                                    Ok(_) => this.refresh_beads_hub(cx),
                                                    Err(e) => this.beads_notify(e, true, cx),
                                                }
                                            })),
                                        )
                                    }),
                            )
                            .child(div().text_sm().text_color(c::text()).child(title))
                    })),
            );

        let convoys = snap
            .and_then(|s| s["prime"]["convoys"].as_array())
            .cloned()
            .unwrap_or_default();
        let hooks = snap
            .and_then(|s| s["hooks"].as_array())
            .cloned()
            .unwrap_or_default();
        let agents = snap
            .and_then(|s| s["agents"].as_array())
            .cloned()
            .unwrap_or_default();
        let mail = snap
            .and_then(|s| s["mail"].as_array())
            .cloned()
            .unwrap_or_default();
        let memories = snap
            .and_then(|s| s["memories"].as_array())
            .cloned()
            .unwrap_or_default();

        let right_col = v_flex()
            .id("beads-right-scroll")
            .w(px(380.))
            .flex_none()
            .h_full()
            .overflow_y_scroll()
            .p_3()
            .gap_3()
            .child(
                v_flex()
                    .p_2p5()
                    .gap_1p5()
                    .rounded_md()
                    .bg(c::surface())
                    .border_1()
                    .border_color(c::border())
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(c::accent())
                            .child(format!("Active Convoys & Molecules ({})", convoys.len())),
                    )
                    .when(convoys.is_empty(), |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(c::text_muted())
                                .child("No active convoys or poured molecules."),
                        )
                    })
                    .children(convoys.into_iter().map(|cv| {
                        let cid = cv["id"].as_str().unwrap_or("").to_string();
                        let ctitle = cv["title"].as_str().unwrap_or("").to_string();
                        let done = cv["done"].as_u64().unwrap_or(0);
                        let tot = cv["total"].as_u64().unwrap_or(0);
                        h_flex()
                            .gap_2()
                            .text_xs()
                            .child(div().font_family(MONO).text_color(c::purple()).child(cid))
                            .child(
                                div()
                                    .flex_1()
                                    .truncate()
                                    .text_color(c::text())
                                    .child(ctitle),
                            )
                            .child(div().text_color(c::green()).child(format!("{done}/{tot}")))
                    })),
            )
            .child(
                v_flex()
                    .p_2p5()
                    .gap_1p5()
                    .rounded_md()
                    .bg(c::surface())
                    .border_1()
                    .border_color(c::border())
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(c::yellow())
                            .child(format!(
                                "Gas Town GUPP Hooks ({}) & Roster ({})",
                                hooks.len(),
                                agents.len()
                            )),
                    )
                    .when(hooks.is_empty() && agents.is_empty(), |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(c::text_muted())
                                .child("No pinned GUPP hooks or active agent identities yet."),
                        )
                    })
                    .children(hooks.into_iter().map(|hk| {
                        let ag = hk["agent"].as_str().unwrap_or("").to_string();
                        let bid = hk["bead_id"].as_str().unwrap_or("").to_string();
                        let note = hk["handoff_note"].as_str().unwrap_or("").to_string();
                        v_flex()
                            .text_xs()
                            .child(
                                h_flex()
                                    .gap_1()
                                    .child(div().font_semibold().text_color(c::yellow()).child(ag))
                                    .child(div().text_color(c::text_muted()).child("→"))
                                    .child(
                                        div().font_family(MONO).text_color(c::accent()).child(bid),
                                    ),
                            )
                            .when(!note.is_empty(), |d| {
                                d.child(div().text_color(c::text_muted()).child(note))
                            })
                    }))
                    .children(agents.into_iter().map(|ag| {
                        let name = ag["name"].as_str().unwrap_or("").to_string();
                        let role = ag["role"].as_str().unwrap_or("polecat").to_string();
                        let st = ag["status"].as_str().unwrap_or("idle").to_string();
                        let done = ag["completed_count"].as_u64().unwrap_or(0);
                        h_flex()
                            .gap_2()
                            .text_xs()
                            .child(
                                div()
                                    .text_color(c::text())
                                    .child(format!("{name} ({role})")),
                            )
                            .child(div().flex_1())
                            .child(
                                div()
                                    .text_color(c::text_muted())
                                    .child(format!("{st} · {done} done")),
                            )
                    })),
            )
            .when(!mail.is_empty(), |d| {
                d.child(
                    v_flex()
                        .p_2p5()
                        .gap_1p5()
                        .rounded_md()
                        .bg(c::surface())
                        .border_1()
                        .border_color(c::border())
                        .child(
                            div()
                                .text_xs()
                                .font_semibold()
                                .text_color(c::purple())
                                .child(format!("Gas Town Agent Mail ({})", mail.len())),
                        )
                        .children(mail.into_iter().rev().take(6).map(|m| {
                            let from = m["from"].as_str().unwrap_or("").to_string();
                            let to = m["to"].as_str().unwrap_or("").to_string();
                            let subj = m["subject"].as_str().unwrap_or("").to_string();
                            let acked = m["acked"].as_bool().unwrap_or(false);
                            h_flex()
                                .gap_1()
                                .text_xs()
                                .child(
                                    div()
                                        .text_color(if acked {
                                            c::text_muted()
                                        } else {
                                            c::green()
                                        })
                                        .child(format!("{from}→{to}:")),
                                )
                                .child(div().flex_1().truncate().text_color(c::text()).child(subj))
                        })),
                )
            })
            .child(
                v_flex()
                    .p_2p5()
                    .gap_2()
                    .rounded_md()
                    .bg(c::surface())
                    .border_1()
                    .border_color(c::border())
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(c::green())
                            .child(format!("Durable Project Memory ({})", memories.len())),
                    )
                    .child(Textarea::new(&self.beads_hub.mem_key_input))
                    .child(Textarea::new(&self.beads_hub.mem_fact_input))
                    .child(
                        Button::new("beads-remember-btn")
                            .primary()
                            .xsmall()
                            .label("Save Memory")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.beads_remember_from_input(window, cx);
                            })),
                    )
                    .children(memories.into_iter().take(12).map(|m| {
                        let k = m["key"].as_str().unwrap_or("").to_string();
                        let f = m["fact"].as_str().unwrap_or("").to_string();
                        v_flex()
                            .pt_1()
                            .border_t_1()
                            .border_color(c::border())
                            .text_xs()
                            .child(div().font_family(MONO).text_color(c::accent()).child(k))
                            .child(div().text_color(c::text_muted()).child(f))
                    })),
            );

        v_flex()
            .size_full()
            .bg(c::bg())
            .child(header)
            .child(h_flex().flex_1().min_h_0().child(left_col).child(right_col))
            .into_any_element()
    }
}
